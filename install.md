# assistente-rs — Installation Guide

This document explains how to build and install **assistente-rs** from source using Cargo.

## Requirements

Before installing assistente-rs, make sure the following packages are available on your Linux system:

* Rust and Cargo
* Qt 6 with the QML modules
* ALSA, OpenSSL, CMake and Clang (see [Build dependencies](#build-dependencies))
* A working audio input device
* A working audio output device

### Install Rust

If Rust and Cargo are not already installed, install them using `rustup`:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

After installation, reload the shell environment:

```bash
source "$HOME/.cargo/env"
```

Verify the installation:

```bash
rustc --version
cargo --version
```

## Build dependencies

On Debian/Ubuntu-based systems, install the packages needed to compile:

```bash
sudo apt install build-essential pkg-config cmake clang libasound2-dev libssl-dev qt6-base-dev qt6-declarative-dev
```

and the QML modules used by the interface:

```bash
sudo apt install qml6-module-qtcore qml6-module-qtquick qml6-module-qtquick-controls qml6-module-qtquick-templates qml6-module-qtquick-window qml6-module-qtquick-layouts qml6-module-qtqml-workerscript
```

On some distributions the QML modules have different names or are already installed together with the desktop.

The first build also downloads the sherpa-onnx library, so an Internet connection is required.

### Optional programs

Some voice commands use external programs, when they are installed:

```bash
sudo apt install ffmpeg playerctl pulseaudio-utils wmctrl wtype vulkan-tools
```

`kdotool`, used to manage windows on KDE Wayland, may have to be installed separately.

## Clone the repository

Clone the project and enter its directory:

```bash
git clone https://github.com/TecnoMas-Engineering/assistente-rs---Italian-voice-assistant-for-Linux.git assistente-rs
cd assistente-rs
```

## Build

Build the project in release mode:

```bash
cargo build --release
```

The compiled executable will be created at:

```text
target/release/assistente-rs
```

## Configuration

assistente-rs uses a JSON configuration file to define settings such as the browser, music player, wake word and voice models. It is searched in this order:

1. `~/.config/assistente-rs/config.json`
2. `/usr/share/assistente-rs/config/config.json` (installed by the `.deb` package)
3. `config/config.json` in the current directory

Copy the default files to your home directory and edit them there:

```bash
mkdir -p ~/.config/assistente-rs
cp config/config.json config/messages_it.json data/stations.json ~/.config/assistente-rs/
```

`stations.json` is the list of radio stations. The lists of installed programs and browser bookmarks are created automatically in the same directory at every start.

Example:

```json
{
  "always_on_top": false,
  "botname": "MA.R.CO",
  "browser": "vivaldi-stable",
  "deltavolume": 10,
  "layout": "uniwindow",
  "musicplayer": "strawberry",
  "piper_bin": "~/.local/bin/piper",
  "piper_model": "~/.local/share/assistente-rs/piper/voce_marco.onnx",
  "sleep_time": 30,
  "speaker_id_model": "~/.local/share/assistente-rs/speaker-id/wespeaker_en_voxceleb_CAM++.onnx",
  "wakeword": "marco"
}
```

Paths beginning with `~` are expanded to the user's home directory. If `browser` or `musicplayer` is an empty string (`""`), assistente-rs tries to detect the system default.

The file must be valid JSON: comments and a comma after the last entry are not allowed.

### API keys

Online speech recognition uses Groq, and YouTube searches use the YouTube API. Put your own keys in `~/.config/assistente-rs/.env`:

```text
API_KEY_GROQ=your_key
API_KEY_YOUTUBE=your_key
```

Never publish this file.

## Offline speech recognition

For offline speech recognition, assistente-rs uses **Whisper**.

**The model does not have to be downloaded by hand**: if it is missing, assistente-rs downloads it when an Internet connection is available and saves it in:

```text
~/.local/share/assistente-rs/whisper/
```

The model is chosen automatically:

| Hardware | Model |
|---|---|
| Vulkan GPU and at least 16 GB of RAM | `ggml-medium.bin` |
| Everything else | `ggml-small.bin` |

To choose it yourself, add `whisper_model` to `config.json`. Standard names such as `ggml-base.bin` are downloaded automatically too:

```json
"whisper_model": "~/.local/share/assistente-rs/whisper/ggml-base.bin"
```

Start assistente-rs at least once with an Internet connection before using it offline: without the model, it cannot start offline.

## Offline text-to-speech

For offline text-to-speech, assistente-rs uses **Piper**.

The Piper executable is configured with:

```json
"piper_bin": "~/.local/bin/piper"
```

The voice model is configured with:

```json
"piper_model": "~/.local/share/assistente-rs/piper/voce_marco.onnx"
```

The Piper `.onnx` model must have its corresponding `.onnx.json` configuration file in the same directory.

For example:

```text
~/.local/share/assistente-rs/piper/
├── voce_marco.onnx
└── voce_marco.onnx.json
```

`voce_marco` is a custom voice and is not included in the repository. You can use any other Piper voice, for example one of the [Italian voices](https://huggingface.co/rhasspy/piper-voices/tree/main/it/it_IT): set its path in `piper_model`.

## Online and offline operation

assistente-rs can operate in two modes.

### Online mode

When an Internet connection is available, the assistant can use online speech recognition and text-to-speech services.

### Offline mode

When the system is offline, assistente-rs can use local models:

```text
Speech recognition → Whisper
Text-to-speech     → Piper
```

This allows the core voice interaction to continue without an Internet connection.

## Running the assistant

To run the release build directly:

```bash
./target/release/assistente-rs
```

Alternatively, from the project directory:

```bash
cargo run --release
```

## Speaker recognition (optional)

To recognize who is speaking, download the model to the path specified by `speaker_id_model`. If the file is missing, this feature is simply disabled.

```bash
mkdir -p ~/.local/share/assistente-rs/speaker-id
curl -L -o ~/.local/share/assistente-rs/speaker-id/wespeaker_en_voxceleb_CAM++.onnx \
  https://github.com/k2-fsa/sherpa-onnx/releases/download/speaker-recongition-models/wespeaker_en_voxceleb_CAM++.onnx
```

## Starting it from any directory

Copy the configuration files as described in [Configuration](#configuration), then create a link to the executable:

```bash
sudo ln -sf "$PWD/target/release/assistente-rs" /usr/local/bin/assistente-rs
```

Use a link, not a copy: the executable needs the libraries next to it in `target/release`. Keep the project directory where it is.

## Building the .deb package

The package includes the Piper voice and the speaker recognition model. They are not in the repository: if you already use them with assistente-rs, copy them from your home. From the project directory:

```bash
mkdir -p packaging/models/piper packaging/models/speaker-id
cp ~/.local/share/assistente-rs/piper/voce_marco.onnx* packaging/models/piper/
cp ~/.local/share/assistente-rs/speaker-id/wespeaker_en_voxceleb_CAM++.onnx packaging/models/speaker-id/
```

Then build the package and install it:

```bash
cargo install cargo-deb
cargo build --release
cargo deb --no-build
sudo apt install ./target/debian/assistente-rs_*.deb
```

The package also:

* starts assistente-rs automatically at login, for all users;
* copies the missing models to each user's home directory;
* adds `/etc/sudoers.d/assistente`, which lets members of the `sudo` group run the system update commands without a password.

## Updating and rebuilding

After modifying the source code, rebuild the release version:

```bash
cargo build --release
```

The link in `/usr/local/bin` does not have to be recreated.

## Troubleshooting

### Check the Rust installation

```bash
rustc --version
cargo --version
```

### Check Piper

```bash
~/.local/bin/piper --help
```

### Check the Piper model

```bash
ls -lh ~/.local/share/assistente-rs/piper/
```

The directory should contain both the `.onnx` model and its `.onnx.json` configuration file.

### "key must be a string" at startup

`config.json` is not valid JSON: remove comments and any comma after the last entry.

### Check the Whisper model

```bash
ls -lh ~/.local/share/assistente-rs/whisper/
```

### Rebuild from scratch

If the build behaves unexpectedly:

```bash
cargo clean
cargo build --release
```

## Project structure

A typical assistente-rs source tree contains:

```text
assistente-rs/
├── Cargo.toml
├── Cargo.lock
├── build.rs
├── config/
│   ├── config.json
│   └── messages_it.json
├── data/
│   └── stations.json
├── packaging/
│   └── ...
├── src/
│   ├── main.rs
│   ├── intent.rs
│   ├── vocalrecon.rs
│   ├── tts.rs
│   └── ...
├── ui/
│   └── ...
└── target/
    └── release/
        └── assistente-rs
```

## License

See the `LICENSE` file included with the project.
