# Tuxie

A small Siri-style voice assistant for Linux, written in Rust. It runs fully
offline: speech recognition uses [Vosk](https://alphacephei.com/vosk/), and
commands are matched with plain keyword rules. There's no cloud service and no LLM.

```
you:  computer what time is it
tuxie: It's 8:26 PM.
you:  computer
tuxie: Yes?
you:  set a timer for five minutes
tuxie: Timer set for 5 minutes.
```

## What it can do

| Say (after the wake word)              | What happens                               |
|----------------------------------------|--------------------------------------------|
| what time is it / what's the date      | Tells the time or date                     |
| set a timer for two minutes            | Speaks and shows a notification when done |
| what is twelve times four              | Simple maths (plus, minus, times, divided by) |
| open terminal / files / downloads / firefox | Launches apps or opens folders        |
| search for rust tutorials / who is ada lovelace | Opens a DuckDuckGo search          |
| volume up / volume down / set volume to fifty / mute | Changes the volume (PipeWire or PulseAudio) |
| how's my battery                       | Battery level and charging state           |
| lock the screen / take a screenshot    | Desktop actions                            |
| tell me a joke / hello / thank you     | Small talk                                 |
| what can you do                        | Lists the commands                         |
| goodbye / stop                         | Quits                                      |

## Setup

Requirements: Rust (via [rustup](https://rustup.rs)), `arecord` (alsa-utils) or
`pw-record`, and `espeak-ng` for speech output. On Fedora:

```sh
sudo dnf install alsa-utils espeak-ng
curl https://sh.rustup.rs -sSf | sh
```

Then download the Vosk library and English model (~40 MB), then build:

```sh
./setup.sh
cargo run --release
```

`setup.sh` puts `libvosk.so` in `./vosk-lib` and the model in
`~/.local/share/tuxie/model`. The binary finds the library through an embedded
rpath, so keep `vosk-lib` where it is (or set `VOSK_LIB_DIR` when building).

## Start automatically at login

`tuxie.service` is a systemd user service that starts Tuxie with your desktop
session and restarts it if it crashes. It expects the binary at
`~/.cargo/bin/tuxie`, which is where `cargo install --path .` puts it.

```sh
cargo install --path .
mkdir -p ~/.config/systemd/user
cp tuxie.service ~/.config/systemd/user/
systemctl --user daemon-reload
systemctl --user enable --now tuxie
```

Managing it:

```sh
systemctl --user status tuxie       # is it running?
journalctl --user -u tuxie -f       # what it hears and says
systemctl --user restart tuxie      # after reinstalling
systemctl --user disable --now tuxie  # turn autostart off
```

To change options (wake word, voice, ...), run `systemctl --user edit tuxie`
and override the command:

```ini
[Service]
ExecStart=
ExecStart=%h/.cargo/bin/tuxie --wake-word "hey linux"
```

## Usage

```
tuxie [OPTIONS]

  -w, --wake-word <WORD>  Wake word [default: computer]
      --no-wake-word      Treat everything heard as a command
  -m, --model <DIR>       Vosk model directory
  -d, --device <DEV>      Recording device (arecord -D / pw-record --target)
      --voice <VOICE>     espeak-ng voice, e.g. en-us or en-gb+f3
      --mute              Print replies instead of speaking them
  -t, --text              Type commands instead of speaking (no mic needed)
  -v, --verbose           Show everything that is heard, as it is heard
```

You can say the wake word together with a command ("computer, open files"). You
can also say it on its own, wait for "Yes?", and give the command within 8 seconds.

Tips:
- Pick a wake word the model recognises reliably. Run with `-v` to see what it
  hears. Multi-word phrases work: `--wake-word "hey linux"`.
- For better accuracy, use a larger model from
  <https://alphacephei.com/vosk/models> (e.g. `vosk-model-en-us-0.22-lgraph`)
  and pass it with `--model`. Models for other languages work too.
- Headphones stop Tuxie from hearing itself. It already ignores audio
  recorded while it is talking.

## How it works

```
arecord ──raw PCM──▶ Vosk recognizer ──text──▶ wake word? ──▶ commands::parse ──▶ commands::execute
 (audio.rs)            (main.rs)                (main.rs)       (Intent enum)       (+ speech.rs TTS)
```

- `src/audio.rs`: runs `arecord`/`pw-record` and reads 16 kHz mono samples from its pipe.
- `src/main.rs`: command-line options, the recognition loop and wake word handling, and text mode.
- `src/commands.rs`: maps text to an `Intent` and carries it out.
- `src/speech.rs`: text-to-speech through `espeak-ng`, `espeak` or `spd-say`.
- `src/util.rs`: helpers, including spoken-number parsing ("twenty five" → 25).

### Adding a command

1. Add a variant to `Intent` in `src/commands.rs`.
2. Match it in `parse()`, e.g. `if has("weather") { return Intent::Weather; }`.
3. Handle it in `execute()`.
4. Add a case to the tests, then run `cargo test`.
