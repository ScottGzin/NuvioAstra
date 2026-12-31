# Nuvio Astra no Linux (Flatpak de teste)

Pacote experimental para Linux x86_64. O app usa a mesma base Rust + Tauri 2 + React do Windows;
no Linux a janela é GTK/WebKitGTK e o player embutido usa `libmpv.so.2` em uma janela X11
gerenciada atrás da janela transparente do app, com os controles HTML sobre o vídeo em tela cheia
igual ao player do Windows (X11 ou XWayland com compositor).

## O que já funciona

- Primeiro acesso com a tela de login da conta Nuvio (quando o build recebe a configuração pública
  do Supabase, como o build oficial do Windows); ao entrar, perfis, addons, biblioteca e progresso
  são sincronizados automaticamente. Quem preferir pode clicar em "Continuar sem conta".
- Abertura do app, perfis locais, catálogos da Home, busca, detalhes, biblioteca e addons.
- Reprodução de mídia direta no player embutido (libmpv empacotado com as bibliotecas que o runtime
  GNOME não fornece).
- Perfil e addons ficam em `~/.var/app/tv.nuvio.nextgen/data/nuvio-nextgen` (dados locais; nenhuma
  conta Nuvio é obrigatória para usar addons locais).
- O `--selftest`/`--selftest-addon` grava o relatório normalmente; as checagens de captura de tela
  do autoteste e PiP nativo ficam de fora no Linux.

## Limitações desta primeira versão

- Exige X11 ou XWayland (`GDK_BACKEND=x11` é ativado automaticamente quando há `DISPLAY`) com um
  compositor gráfico (GNOME, KDE, Xfce com compositor, WSLg etc.) para a janela transparente do app
  mostrar o vídeo atrás dos controles. Wayland puro sem XWayland não tem vídeo embutido.
- Picture-in-picture nativo ainda não está disponível (retorna erro).
- P2P/torrent depende de um `nuvio_engine.so` Linux, que ainda não está empacotado.
- Aceleração de vídeo por hardware depende de `/dev/dri` e VA-API funcionando no sistema; em
  ambientes como WSLg o mpv usa renderização por software.
- Filtros de imagem/RTX e melhoria por IA são recursos do Windows e ficam como no-op no Linux.
- Recursos que dependem de chaves próprias do usuário (TMDB, MDBList, debrid etc.) continuam
  dependendo da configuração de cada um.

## Instalar o `.flatpak` de teste

O arquivo é gerado em `dist/linux/Nuvio-Astra-<versão>-x86_64.flatpak`. Em um Linux com Flatpak e
um servidor gráfico X11/XWayland:

```bash
flatpak remote-add --if-not-exists --user flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install --user -y ./Nuvio-Astra-0.2.0-x86_64.flatpak
flatpak run tv.nuvio.nextgen
```

O runtime necessário é `org.gnome.Platform//50`. Se ele não estiver instalado, o Flatpak tenta
buscá-lo no repositório configurado; também é possível instalá-lo antes:

```bash
flatpak install --user -y flathub org.gnome.Platform//50
```

Para remover o app de teste:

```bash
flatpak uninstall --user -y tv.nuvio.nextgen
```

Os dados do app ficam em `~/.var/app/tv.nuvio.nextgen/data/nuvio-nextgen`. Remover o app não apaga
esses dados; apague a pasta manualmente apenas se quiser zerar o perfil local.

## Testar catálogos e reprodução sem conta real

O script `flatpak/demo/run-demo.sh` sobe um addon simulado em `http://127.0.0.1:8791` (manifesto,
catálogos de filmes e séries, metadados, artes SVG e uma fonte direta de teste) e abre o app com um
perfil de demonstração **isolado** em
`~/.var/app/tv.nuvio.nextgen/data/demo/nuvio-nextgen` (não toca nos dados normais do app).

Esse demo mantém o primeiro acesso igual ao app: abre a tela de login da conta Nuvio; clique em
**"Continuar sem conta"** para entrar no perfil simulado e ver os catálogos locais. Para pular a
tela de login em testes automatizados, use `NUVIO_DEMO_SKIP_LOGIN=1`.

Requisitos: `python3`. O script inclui um clipe local gerado de 60 s (~0,9 MB, com áudio) servido
somente em `127.0.0.1`; não é necessário baixar nada para testar catálogos e reprodução. Se o clipe
for removido, o script tenta baixar um vídeo público de teste e, sem rede, usa um vídeo público
como fallback.

```bash
# app Flatpak instalado: abre a tela de login; use "Continuar sem conta" para ver o perfil local
# "Perfil Demo" + addon "Nuvio Demo (simulado)"
bash packaging/linux/flatpak/demo/run-demo.sh flatpak

# ir direto ao perfil simulado (sem passar pela tela de login; usado nos testes automatizados)
NUVIO_DEMO_SKIP_LOGIN=1 bash packaging/linux/flatpak/demo/run-demo.sh flatpak

# alternativa usando o binário compilado direto no WSL/Linux (sem Flatpak)
bash packaging/linux/flatpak/demo/run-demo.sh host
```

O addon simulado fica em `127.0.0.1:8791` (ou `NUVIO_DEMO_PORT`). A porta é liberada ao fechar o
app. Nenhuma conta Nuvio, addon real ou dado pessoal é usado.

Teste automatizado focado em catálogo + fonte + player, sem conta real:

```bash
REPORT="$HOME/.var/app/tv.nuvio.nextgen/data/demo/demo-report.json"
NUVIO_DEMO_SKIP_LOGIN=1 bash packaging/linux/flatpak/demo/run-demo.sh flatpak \
  --selftest-addon "Nuvio Demo" "$REPORT"
```

No relatório, as checagens de vídeo (tempo, resolução, faixas, headers do addon, troca de faixas)
são as relevantes; captura de tela e PiP aparecem como falha esperada no Linux.

## Compilar o Flatpak

Para o login/sincronização da conta Nuvio funcionar no build Linux, o `build.rs` do app precisa da
configuração **pública** do Supabase, igual ao build Windows: variáveis de ambiente
`NUVIO_SUPABASE_URL`, `NUVIO_SUPABASE_ANON_KEY` (e opcionalmente `NUVIO_SUPABASE_FALLBACK_URL`) ou
um `local.properties` na raiz do projeto ou um nível acima (arquivo ignorado pelo Git; nunca use
chave secreta/service role). Sem isso, o app é compilado sem a tela de conta.

Requisitos no host de build (Ubuntu 24.04/WSL2):

```bash
sudo apt-get install -y flatpak flatpak-builder libmpv-dev python3
flatpak remote-add --if-not-exists flathub https://flathub.org/repo/flathub.flatpakrepo
flatpak install -y flathub org.gnome.Platform//50 org.gnome.Sdk//50
```

Build:

```bash
cargo build --release -p nuvio-desktop
(cd apps/nuvio-desktop/web && npm run build)
bash packaging/linux/flatpak/build-flatpak.sh
```

O script copia `libmpv.so.2` e a closure de bibliotecas do host que não existem no
`org.gnome.Platform//50` para dentro do app; o binário do app continua usando as bibliotecas do
runtime para GTK/WebKitGTK. O resultado fica em `dist/linux/`.

Variáveis úteis do script de build: `FLATPAK_RUNTIME_VERSION` (padrão `50`), `NUVIO_LINUX_BIN`
(caminho do binário já compilado) e o primeiro argumento com o caminho de saída do `.flatpak`.
