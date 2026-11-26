# Ilha

Uma "ilha dinâmica" para o Windows: um notch de vidro no topo da tela que mostra a música tocando, a letra sincronizada e atalhos do dia a dia. Feito em Rust, direto na API do Windows (Direct2D + Windows.UI.Composition), sem navegador embutido.

## O que faz

- **Música**: capa, título, controles, barra de tempo e volume de qualquer player que fale com o Windows (Spotify, Spotifast, navegador...).
- **Letra sincronizada**: letra oficial do Spotify quando o Spotifast já baixou, senão [LRCLIB](https://lrclib.net). Clique numa linha para pular para ela. Linhas longas quebram em vez de cortar.
- **Spotify** (opcional): playlist inteira com busca, adicionar à fila ou à playlist, tocar qualquer música e a fila no estilo do Spotify.
- **Tarefas**, **lembrete de beber água** (com mascote), **calendário e clima** ([Open-Meteo](https://open-meteo.com)).
- **Shelf**: arraste arquivos para o notch e pegue de volta depois.
- **Copiar texto da tela** (OCR do Windows): `Win+Shift+T`.
- **Uso do sistema**: RAM, CPU e GPU.
- HUD de volume e brilho, modo mini em jogos e tela cheia, abrir com o Windows.

Para trocar de página no notch aberto, use a roda do mouse (ou clique) no ícone do canto superior direito.

## Instalar

Baixe o `IlhaSetup.exe` em [Releases](../../releases). Ele instala só para o seu usuário (sem administrador).

Se o antivírus reclamar: o executável não é assinado, e o Ilha lê a tela (OCR) e as teclas de volume, o que alguns antivírus estranham. Adicione uma exceção para `%LOCALAPPDATA%\Programs\Ilha`.

## Conectar o Spotify (opcional)

Só é usado para a fila e a playlist; o resto funciona sem ele. Tocar e adicionar músicas pela fila exige Spotify Premium.

1. Em [developer.spotify.com/dashboard](https://developer.spotify.com/dashboard), crie um app.
2. Em Redirect URIs, adicione `http://127.0.0.1:43821/callback` e marque **Web API**.
3. Copie o **Client ID**, e no menu do Ilha (ícone na bandeja) clique em **Conectar Spotify**.

Para compilar com um Client ID já embutido (login com um clique), defina `ILHA_SPOTIFY_CLIENT_ID` antes de compilar.

## Compilar

Requisitos: Rust (MSVC) no Windows 10/11.

```powershell
cargo build --release
```

O instalador usa [Inno Setup 6](https://jrsoftware.org/isinfo.php):

```powershell
$env:CARGO_TARGET_DIR = "$PWD\target"; iscc installer\ilha.iss
```

## Créditos

- Fonte [Inter](https://rsms.me/inter/) (SIL Open Font License, ver `assets/fonts/Inter-LICENSE.txt`).
- Letras: [LRCLIB](https://lrclib.net) e, via Spotifast, Spotify.
- Clima: [Open-Meteo](https://open-meteo.com); localização aproximada por IP via [ipwho.is](https://ipwho.is).
