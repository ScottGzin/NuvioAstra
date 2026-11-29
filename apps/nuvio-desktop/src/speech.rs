//! English word recognition for the subtitle sync by ear (as NuvioTV Reshaped does it): an int8
//! Zipformer transducer trained on GigaSpeech, run by sherpa-onnx (Apache-2.0) fully on this
//! computer. Nothing ships with the app: the person turns it on in the subtitle menu and the
//! runtime (k2-fsa's sherpa-onnx 2.0.3 for Windows, about 8 MB) and the model (about 74 MB) are
//! downloaded once, each file pinned by size and SHA-256, into
//! `%LOCALAPPDATA%\NuvioNextGen\speech`. The DLLs are loaded only while a sync uses them.

use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use serde::Serialize;
use sha2::{Digest, Sha256};

const RUNTIME_URL: &str = "https://github.com/k2-fsa/sherpa-onnx/releases/download/v2.0.3/sherpa-onnx-v2.0.3-win-x64-shared-MD-Release-no-tts-lib.tar.bz2";
const RUNTIME_SHA256: &str = "ebf6e870716c0a733b73048acff8efdd7d45febad8c7f06723e028194f09f045";
const RUNTIME_BYTES: u64 = 7_618_597;
/// The DLLs kept from the runtime archive.
const RUNTIME_FILES: [&str; 3] = ["sherpa-onnx-c-api.dll", "onnxruntime.dll", "onnxruntime_providers_shared.dll"];
const MODEL_BASE: &str = "https://huggingface.co/k2-fsa/sherpa-onnx-zipformer-gigaspeech-2023-12-12/resolve/f7515a672ffb69232794aaaa44a0a360f7f25cd1/";
/// (local name, upstream name, bytes, SHA-256).
const MODEL_FILES: [(&str, &str, u64, &str); 4] = [
    ("encoder.int8.onnx", "encoder-epoch-30-avg-1.int8.onnx", 72_850_738, "d3eff4b1bd747bd781a47966795988539227d05638524b0313f26d3a166962d7"),
    ("decoder.int8.onnx", "decoder-epoch-30-avg-1.int8.onnx", 540_688, "2b0580feb757696fa929922670b7126aaee609630349a1809fd5a2aee926d56e"),
    ("joiner.int8.onnx", "joiner-epoch-30-avg-1.int8.onnx", 259_417, "80160e45cca71dd52f6b0a6d3d12be18126f5308b2d4ba03f001300fea377c64"),
    ("tokens.txt", "tokens.txt", 5_020, "0ef7d736bf4de3ef947292e4b119ef13f6808cd5f3aec225a843a7135ac1c2ce"),
];

pub fn total_download_bytes() -> u64 {
    RUNTIME_BYTES + MODEL_FILES.iter().map(|f| f.2).sum::<u64>()
}

pub fn dir() -> PathBuf {
    if let Some(custom) = std::env::var_os("NUVIO_SPEECH_DIR") {
        return PathBuf::from(custom);
    }
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir).join("NuvioNextGen").join("speech")
}

fn runtime_dir() -> PathBuf {
    dir().join("sherpa-onnx-2.0.3")
}

fn model_dir() -> PathBuf {
    dir().join("zipformer-gigaspeech-2023-12-12")
}

/// Whether everything is in place (sizes checked; hashes were checked when downloaded).
pub fn installed() -> bool {
    RUNTIME_FILES.iter().all(|f| runtime_dir().join(f).is_file()) && MODEL_FILES.iter().all(|(name, _, size, _)| std::fs::metadata(model_dir().join(name)).is_ok_and(|m| m.len() == *size))
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct SpeechState {
    pub installed: bool,
    pub downloading: bool,
    /// 0..1 while downloading.
    pub progress: f64,
    pub error: Option<String>,
    pub size_mb: u64,
}

fn status() -> &'static Mutex<SpeechState> {
    static STATE: OnceLock<Mutex<SpeechState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(SpeechState::default()))
}

pub fn state() -> SpeechState {
    let mut s = status().lock().expect("speech state").clone();
    s.installed = installed();
    s.size_mb = total_download_bytes().div_ceil(1_000_000);
    s
}

/// Downloads what is missing, reporting 0..1. Each file goes to a `.part` file, is checked, and only
/// then renamed, so a failed transfer never leaves a broken file behind.
pub async fn download(progress: impl Fn(f64) + Send + Sync) -> Result<(), String> {
    {
        let mut s = status().lock().expect("speech state");
        if s.downloading {
            return Err("download already running".into());
        }
        s.downloading = true;
        s.progress = 0.0;
        s.error = None;
    }
    let result = download_all(&progress).await;
    let mut s = status().lock().expect("speech state");
    s.downloading = false;
    s.error = result.as_ref().err().cloned();
    result
}

async fn download_all(progress: &(dyn Fn(f64) + Sync)) -> Result<(), String> {
    let total = total_download_bytes() as f64;
    let mut done = 0u64;
    let report = |bytes: u64| {
        let value = (bytes as f64 / total).min(1.0);
        status().lock().expect("speech state").progress = value;
        progress(value);
    };
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::limited(10)).connect_timeout(std::time::Duration::from_secs(20)).build().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(model_dir()).map_err(|e| e.to_string())?;
    for (name, upstream, size, sha) in MODEL_FILES {
        let target = model_dir().join(name);
        if !std::fs::metadata(&target).is_ok_and(|m| m.len() == size) {
            fetch(&client, &format!("{MODEL_BASE}{upstream}"), &target, size, sha, &|n| report(done + n)).await?;
        }
        done += size;
        report(done);
    }
    if !RUNTIME_FILES.iter().all(|f| runtime_dir().join(f).is_file()) {
        let archive = dir().join("sherpa-onnx-runtime.tar.bz2");
        fetch(&client, RUNTIME_URL, &archive, RUNTIME_BYTES, RUNTIME_SHA256, &|n| report(done + n)).await?;
        unpack_runtime(&archive, &runtime_dir())?;
        let _ = std::fs::remove_file(&archive);
    }
    report(total as u64);
    Ok(())
}

/// Takes the DLLs out of the runtime archive (Windows' own tar reads .tar.bz2) into `into`.
fn unpack_runtime(archive: &Path, into: &Path) -> Result<(), String> {
    let unpacked = into.with_file_name("unpack");
    let _ = std::fs::remove_dir_all(&unpacked);
    std::fs::create_dir_all(&unpacked).map_err(|e| e.to_string())?;
    let tar = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("tar.exe");
    let mut command = std::process::Command::new(&tar);
    command.arg("-xjf").arg(archive).arg("-C").arg(&unpacked);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let status = command.status().map_err(|e| format!("tar: {e}"))?;
    if !status.success() {
        let _ = std::fs::remove_dir_all(&unpacked);
        return Err(format!("tar: {status}"));
    }
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    for file in RUNTIME_FILES {
        let found = find_file(&unpacked, file).ok_or_else(|| format!("{file} not in the runtime archive"))?;
        std::fs::copy(&found, into.join(file)).map_err(|e| e.to_string())?;
    }
    let _ = std::fs::remove_dir_all(&unpacked);
    Ok(())
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if path.file_name().is_some_and(|f| f.eq_ignore_ascii_case(name)) {
            return Some(path);
        }
    }
    None
}

async fn fetch(client: &reqwest::Client, url: &str, target: &Path, size: u64, sha: &str, progress: &(dyn Fn(u64) + Sync)) -> Result<(), String> {
    use std::io::Write;
    let part = target.with_extension("part");
    let mut response = client.get(url).send().await.map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {} for {}", response.status(), target.file_name().unwrap_or_default().to_string_lossy()));
    }
    let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut read = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        read += chunk.len() as u64;
        if read > size {
            let _ = std::fs::remove_file(&part);
            return Err("download larger than expected".into());
        }
        hasher.update(&chunk);
        file.write_all(&chunk).map_err(|e| e.to_string())?;
        progress(read);
    }
    drop(file);
    let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if read != size || digest != sha {
        let _ = std::fs::remove_file(&part);
        return Err(format!("checksum mismatch for {}", target.file_name().unwrap_or_default().to_string_lossy()));
    }
    std::fs::rename(&part, target).map_err(|e| e.to_string())
}

/// Removes the downloaded runtime and model.
pub fn remove() -> Result<(), String> {
    if status().lock().expect("speech state").downloading {
        return Err("download running".into());
    }
    if recognizer_in_use() {
        return Err("in use".into());
    }
    match std::fs::remove_dir_all(dir()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

// ---------------------------------------------------------------- sherpa-onnx C API (2.0.3)

#[repr(C)]
struct FeatureConfig {
    sample_rate: i32,
    feature_dim: i32,
}
type P = *const c_char;
#[repr(C)]
struct Transducer {
    encoder: P,
    decoder: P,
    joiner: P,
}
#[repr(C)]
struct One {
    model: P,
}
#[repr(C)]
struct Whisper {
    encoder: P,
    decoder: P,
    language: P,
    task: P,
    tail_paddings: i32,
    enable_token_timestamps: i32,
    enable_segment_timestamps: i32,
}
#[repr(C)]
struct SenseVoice {
    model: P,
    language: P,
    use_itn: i32,
}
#[repr(C)]
struct Moonshine {
    preprocessor: P,
    encoder: P,
    uncached_decoder: P,
    cached_decoder: P,
    merged_decoder: P,
}
#[repr(C)]
struct Two {
    encoder: P,
    decoder: P,
}
#[repr(C)]
struct Canary {
    encoder: P,
    decoder: P,
    src_lang: P,
    tgt_lang: P,
    use_pnc: i32,
}
#[repr(C)]
struct FunAsrNano {
    encoder_adaptor: P,
    llm: P,
    embedding: P,
    tokenizer: P,
    system_prompt: P,
    user_prompt: P,
    max_new_tokens: i32,
    temperature: f32,
    top_p: f32,
    seed: i32,
    language: P,
    itn: i32,
    hotwords: P,
}
#[repr(C)]
struct Qwen3 {
    conv_frontend: P,
    encoder: P,
    decoder: P,
    tokenizer: P,
    max_total_len: i32,
    max_new_tokens: i32,
    temperature: f32,
    top_p: f32,
    seed: i32,
    hotwords: P,
}
#[repr(C)]
struct Cohere {
    encoder: P,
    decoder: P,
    language: P,
    use_punct: i32,
    use_itn: i32,
}
#[repr(C)]
struct ModelConfig {
    transducer: Transducer,
    paraformer: One,
    nemo_ctc: One,
    whisper: Whisper,
    tdnn: One,
    tokens: P,
    num_threads: i32,
    debug: i32,
    provider: P,
    model_type: P,
    modeling_unit: P,
    bpe_vocab: P,
    telespeech_ctc: P,
    sense_voice: SenseVoice,
    moonshine: Moonshine,
    fire_red_asr: Two,
    dolphin: One,
    zipformer_ctc: One,
    canary: Canary,
    wenet_ctc: One,
    omnilingual: One,
    medasr: One,
    funasr_nano: FunAsrNano,
    fire_red_asr_ctc: One,
    qwen3_asr: Qwen3,
    cohere_transcribe: Cohere,
}
#[repr(C)]
struct LmConfig {
    model: P,
    scale: f32,
}
#[repr(C)]
struct HomophoneReplacer {
    dict_dir: P,
    lexicon: P,
    rule_fsts: P,
}
#[repr(C)]
struct CtcFst {
    graph: P,
    max_active: i32,
}
#[repr(C)]
struct RecognizerConfig {
    feat_config: FeatureConfig,
    model_config: ModelConfig,
    lm_config: LmConfig,
    decoding_method: P,
    max_active_paths: i32,
    hotwords_file: P,
    hotwords_score: f32,
    rule_fsts: P,
    rule_fars: P,
    blank_penalty: f32,
    hr: HomophoneReplacer,
    ctc_fst_decoder_config: CtcFst,
}

type CreateRecognizer = unsafe extern "C" fn(*const RecognizerConfig) -> *const c_void;
type DestroyRecognizer = unsafe extern "C" fn(*const c_void);
type CreateStream = unsafe extern "C" fn(*const c_void) -> *const c_void;
type DestroyStream = unsafe extern "C" fn(*const c_void);
type AcceptWaveform = unsafe extern "C" fn(*const c_void, i32, *const f32, i32);
type Decode = unsafe extern "C" fn(*const c_void, *const c_void);
type ResultJson = unsafe extern "C" fn(*const c_void) -> *const c_char;
type DestroyJson = unsafe extern "C" fn(*const c_char);

/// A loaded recogniser. Transcriptions run one at a time.
pub struct Recognizer {
    _library: libloading::Library,
    handle: *const c_void,
    destroy: DestroyRecognizer,
    create_stream: CreateStream,
    destroy_stream: DestroyStream,
    accept: AcceptWaveform,
    decode: Decode,
    json: ResultJson,
    destroy_json: DestroyJson,
    lock: Mutex<()>,
}

// SAFETY: the sherpa-onnx recogniser may be used from any thread; calls are serialised by `lock`.
unsafe impl Send for Recognizer {}
unsafe impl Sync for Recognizer {}

impl Drop for Recognizer {
    fn drop(&mut self) {
        // SAFETY: `handle` came from SherpaOnnxCreateOfflineRecognizer and is destroyed once.
        unsafe { (self.destroy)(self.handle) };
    }
}

fn shared() -> &'static Mutex<Option<Arc<Recognizer>>> {
    static SHARED: OnceLock<Mutex<Option<Arc<Recognizer>>>> = OnceLock::new();
    SHARED.get_or_init(|| Mutex::new(None))
}

fn recognizer_in_use() -> bool {
    shared().lock().expect("recognizer").as_ref().is_some_and(|r| Arc::strong_count(r) > 1)
}

/// The recogniser, loaded on first use and kept while the app runs (loading takes a few seconds).
pub fn recognizer() -> Result<Arc<Recognizer>, String> {
    let mut slot = shared().lock().expect("recognizer");
    if let Some(r) = slot.as_ref() {
        return Ok(r.clone());
    }
    if !installed() {
        return Err("speech model not installed".into());
    }
    let made = Arc::new(Recognizer::load(&runtime_dir(), &model_dir())?);
    *slot = Some(made.clone());
    Ok(made)
}

/// Frees the recogniser when nothing uses it (after a sync ends).
pub fn release_if_idle() {
    let mut slot = shared().lock().expect("recognizer");
    if slot.as_ref().is_some_and(|r| Arc::strong_count(r) == 1) {
        *slot = None;
    }
}

impl Recognizer {
    fn load(runtime: &Path, model: &Path) -> Result<Self, String> {
        let library_path = runtime.join("sherpa-onnx-c-api.dll");
        // SAFETY: loading a DLL runs its initialisers; this is the pinned sherpa-onnx build. Its
        // dependency (onnxruntime.dll) sits next to it and is found through the altered search path.
        let library = unsafe { libloading::os::windows::Library::load_with_flags(&library_path, libloading::os::windows::LOAD_WITH_ALTERED_SEARCH_PATH) }.map_err(|e| format!("sherpa-onnx: {e}"))?;
        let library: libloading::Library = library.into();
        // SAFETY: the symbol types follow c-api.h of sherpa-onnx 2.0.3.
        unsafe {
            let create: CreateRecognizer = *library.get(b"SherpaOnnxCreateOfflineRecognizer\0").map_err(|e| e.to_string())?;
            let destroy: DestroyRecognizer = *library.get(b"SherpaOnnxDestroyOfflineRecognizer\0").map_err(|e| e.to_string())?;
            let create_stream: CreateStream = *library.get(b"SherpaOnnxCreateOfflineStream\0").map_err(|e| e.to_string())?;
            let destroy_stream: DestroyStream = *library.get(b"SherpaOnnxDestroyOfflineStream\0").map_err(|e| e.to_string())?;
            let accept: AcceptWaveform = *library.get(b"SherpaOnnxAcceptWaveformOffline\0").map_err(|e| e.to_string())?;
            let decode: Decode = *library.get(b"SherpaOnnxDecodeOfflineStream\0").map_err(|e| e.to_string())?;
            let json: ResultJson = *library.get(b"SherpaOnnxGetOfflineStreamResultAsJson\0").map_err(|e| e.to_string())?;
            let destroy_json: DestroyJson = *library.get(b"SherpaOnnxDestroyOfflineStreamResultJson\0").map_err(|e| e.to_string())?;
            let path = |name: &str| CString::new(model.join(name).to_string_lossy().into_owned()).map_err(|e| e.to_string());
            let (encoder, decoder, joiner, tokens) = (path("encoder.int8.onnx")?, path("decoder.int8.onnx")?, path("joiner.int8.onnx")?, path("tokens.txt")?);
            let (provider, model_type, method) = (CString::new("cpu").expect("c"), CString::new("transducer").expect("c"), CString::new("greedy_search").expect("c"));
            let mut config: RecognizerConfig = std::mem::zeroed();
            config.feat_config = FeatureConfig { sample_rate: 16_000, feature_dim: 80 };
            config.model_config.transducer = Transducer { encoder: encoder.as_ptr(), decoder: decoder.as_ptr(), joiner: joiner.as_ptr() };
            config.model_config.tokens = tokens.as_ptr();
            config.model_config.num_threads = 2;
            config.model_config.provider = provider.as_ptr();
            config.model_config.model_type = model_type.as_ptr();
            config.decoding_method = method.as_ptr();
            let handle = create(&config);
            if handle.is_null() {
                return Err("the speech model could not be loaded".into());
            }
            Ok(Self { _library: library, handle, destroy, create_stream, destroy_stream, accept, decode, json, destroy_json, lock: Mutex::new(()) })
        }
    }

    /// Words of 16 kHz mono `samples`: (seconds from the start, word).
    pub fn transcribe(&self, samples: &[f32]) -> Vec<(f64, String)> {
        let _guard = self.lock.lock().expect("recognizer lock");
        // SAFETY: the stream is created, used and destroyed here; the JSON string is copied then freed.
        let text = unsafe {
            let stream = (self.create_stream)(self.handle);
            if stream.is_null() {
                return Vec::new();
            }
            (self.accept)(stream, 16_000, samples.as_ptr(), samples.len() as i32);
            (self.decode)(self.handle, stream);
            let raw = (self.json)(stream);
            let text = if raw.is_null() { String::new() } else { CStr::from_ptr(raw).to_string_lossy().into_owned() };
            if !raw.is_null() {
                (self.destroy_json)(raw);
            }
            (self.destroy_stream)(stream);
            text
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else { return Vec::new() };
        let tokens: Vec<String> = value["tokens"].as_array().map(|a| a.iter().filter_map(|t| t.as_str().map(str::to_string)).collect()).unwrap_or_default();
        let times: Vec<f32> = value["timestamps"].as_array().map(|a| a.iter().filter_map(|t| t.as_f64().map(|v| v as f32)).collect()).unwrap_or_default();
        nuvio_core::audiosync::asr::engine::merge_tokens(&tokens, &times)
    }
}

#[cfg(test)]
pub(crate) fn layout() -> Vec<(&'static str, usize)> {
    use std::mem::{offset_of, size_of};
    vec![
        ("RecognizerConfig", size_of::<RecognizerConfig>()),
        ("ModelConfig", size_of::<ModelConfig>()),
        ("model_config", offset_of!(RecognizerConfig, model_config)),
        ("tokens", offset_of!(ModelConfig, tokens)),
        ("num_threads", offset_of!(ModelConfig, num_threads)),
        ("provider", offset_of!(ModelConfig, provider)),
        ("model_type", offset_of!(ModelConfig, model_type)),
        ("lm_config", offset_of!(RecognizerConfig, lm_config)),
        ("decoding_method", offset_of!(RecognizerConfig, decoding_method)),
        ("ctc_fst", offset_of!(RecognizerConfig, ctc_fst_decoder_config)),
    ]
}

#[cfg(test)]
mod tests {
    /// The runtime archive already downloaded (`NUVIO_SPEECH_ARCHIVE`) gives the three DLLs.
    #[test]
    #[ignore]
    fn unpacks_the_runtime() {
        let archive = std::path::PathBuf::from(std::env::var("NUVIO_SPEECH_ARCHIVE").expect("NUVIO_SPEECH_ARCHIVE"));
        let into = std::env::temp_dir().join(format!("nuvio-speech-test-{}", std::process::id())).join("runtime");
        super::unpack_runtime(&archive, &into).expect("unpacked");
        for file in super::RUNTIME_FILES {
            assert!(into.join(file).is_file(), "{file}");
        }
        let _ = std::fs::remove_dir_all(into.parent().unwrap());
    }

    /// Prints the layout to compare with a C build of c-api.h (see the scratch check).
    #[test]
    fn config_layout() {
        for (name, value) in super::layout() {
            println!("{name} {value}");
        }
    }

    /// The real recogniser on real English speech (`NUVIO_SPEECH_DIR` with the runtime and model,
    /// `NUVIO_SPEECH_WAV`: 16 kHz mono s16 raw).
    #[test]
    #[ignore]
    fn recognises_english() {
        let raw = std::fs::read(std::env::var("NUVIO_SPEECH_WAV").expect("NUVIO_SPEECH_WAV")).expect("audio");
        let samples: Vec<f32> = raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0).collect();
        let recognizer = super::recognizer().expect("recognizer");
        let words = recognizer.transcribe(&samples);
        println!("{words:?}");
        assert!(words.len() >= 3, "{words:?}");
    }
}
