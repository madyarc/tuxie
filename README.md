# Tuxie

A small Siri-style voice assistant for Linux, written in Rust. It runs fully
offline, with no cloud service and no LLM. A lightweight
[Vosk](https://alphacephei.com/vosk/) model listens for the wake word, OpenAI's
Whisper (run in pure Rust with Hugging Face's [candle](https://github.com/huggingface/candle))
transcribes the command, and commands are matched with plain keyword rules.

```
you:  computer what time is it
tuxie: It's 8:26 PM.
you:  computer
tuxie: Yes?
you:  set a timer for five minutes
tuxie: Timer set for 5 minutes.
```

## What it can do

**Apps and windows.** Tuxie checks what's already open before launching anything.

| Say (after the wake word) | What happens |
|---|---|
| open firefox / open the browser | Opens a **new tab** if Firefox is already running, otherwise starts it |
| open spotify / terminal / text editor / calculator | Switches to the app if it's open, otherwise starts it. Works with anything in your app menu, including Flatpaks |
| open a new terminal window | Always starts a new window |
| open youtube / open github dot com | Opens the site in a new browser tab |
| open downloads / documents / home folder | Opens the folder in the file manager |
| switch to slack / go to youtube | Brings the app (or the window showing that page) to the front |
| new tab | Opens a blank tab in your browser |
| close firefox / close this window | Closes windows (apps still ask before discarding work) |
| minimize this / maximize the window / make it full screen | Window sizing |
| show the desktop | Minimizes everything (say it again to restore) |
| what apps are open | Lists open apps |

**Media, web and system**

| Say | What happens |
|---|---|
| pause / play / next song / previous song | Controls whatever is playing (Spotify, Firefox, phone via KDE Connect…) |
| what song is this | Title and artist |
| what's the weather / will it rain tomorrow in boston / weather update for philly | Forecast from [Open-Meteo](https://open-meteo.com) (free, no account). Remembers the last city |
| search for rust tutorials / who is ada lovelace / when is the next train | DuckDuckGo search in a new tab. Any question Tuxie can't answer itself goes here |
| play lofi beats on youtube | YouTube search |
| volume up / set volume to fifty / mute | Volume (PipeWire or PulseAudio) |
| brightness down / set brightness to thirty | Screen brightness |
| turn off wifi / turn on bluetooth / am I connected | Network and Bluetooth |
| how's my battery / is it charging / is the charger plugged in | Battery level, charger and power profile |
| what's the power profile / switch to power saver / performance mode / balanced mode | Power profiles (power-profiles-daemon or Fedora's tuned-ppd, over D-Bus) |
| lock the screen / take a screenshot / suspend | Desktop actions |
| shut down / restart / log out | Asks "are you sure?" first; answer yes or no without the wake word |
| set a timer for two minutes / set a reminder for ten minutes / remind me to call mom in an hour | Timers and reminders (spoken + notification) |
| what time is it / what is twelve times four | Time and simple maths |
| tell me a joke / what can you do | Small talk and help |
| goodbye | Quits Tuxie |

Two commands can be joined with "and" or "then": "open spotify and play a song"
starts Spotify, waits for it, then presses play in Spotify.

Weather is the only feature that uses the internet (besides opening web pages):
the city name is sent to Open-Meteo.

Window control and brightness use KDE Plasma's D-Bus interfaces. On other
desktops, apps still launch, but switching, closing and listing windows aren't available.

## Setup

Requirements: Rust (via [rustup](https://rustup.rs)), `arecord` (alsa-utils) or
`pw-record`, and `espeak-ng` for speech output. On Fedora:

```sh
sudo dnf install alsa-utils espeak-ng
curl https://sh.rustup.rs -sSf | sh
```

Then download the Vosk library, the Vosk wake-word model (~40 MB) and the
Whisper command model, then build:

```sh
./setup.sh
cargo run --release
```

`setup.sh` puts `libvosk.so` in `./vosk-lib`, the Vosk model in
`~/.local/share/tuxie/model` and the Whisper model in
`~/.local/share/tuxie/whisper`. The binary finds the library through an embedded
rpath, so keep `vosk-lib` where it is (or set `VOSK_LIB_DIR` when building).
Without a Whisper model, Tuxie still works, using Vosk for commands too.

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
      --list-apps         Show the apps Tuxie can open
      --list-windows      Show the windows Tuxie can see (KDE Plasma)
```

You can say the wake word together with a command ("computer, open files"). You
can also say it on its own, wait for "Yes?", and give the command within 8 seconds.

Tips:
- Pick a wake word the model recognises reliably. Run with `-v` to see what it
  hears. Multi-word phrases work: `--wake-word "hey linux"`.
- Any Hugging Face Whisper model with a `model.safetensors` works for
  commands; see the top of `setup.sh` to switch. Larger is more accurate but
  slower.
- Headphones stop Tuxie from hearing itself. It already ignores audio
  recorded while it is talking.

## How it works

```
arecord ──PCM──▶ Vosk (always on) ──"computer"?──▶ Whisper (just the command) ──▶ commands::parse ──▶ actions::execute
 (audio.rs)        (main.rs)                         (whisper.rs)                  (Intent enum)       (apps, desktop, speech)
```

Vosk is small enough to run all the time but makes many mistakes, so it only
decides whether the wake word was said. The audio from the wake word on is
then cut out and transcribed by Whisper, which is far more accurate but too
heavy to run continuously.

- `src/audio.rs`: runs `arecord`/`pw-record` and reads 16 kHz mono samples from its pipe.
- `src/main.rs`: command-line options, the listening loop, wake word and yes/no handling, and text mode.
- `src/stt.rs`: the `Transcriber` interface and wake-word location.
- `src/whisper.rs`: Whisper inference with candle, including the mel filterbank.
- `src/commands.rs`: maps text to an `Intent` (pure and unit tested).
- `src/actions.rs`: carries out intents. `open` decides between switching, a new tab, or launching.
- `src/apps.rs`: finds installed apps from `.desktop` files and default-app settings.
- `src/desktop.rs`: D-Bus: KWin window scripts, media players (MPRIS), brightness, logout/shutdown.
- `src/speech.rs`: text-to-speech through `espeak-ng`, `espeak` or `spd-say`.
- `src/power.rs`: power profiles over D-Bus and charger state.
- `src/weather.rs`: weather lookups with Open-Meteo, through `curl`.
- `src/router.rs`: experimental FunctionGemma fallback (see below).
- `src/util.rs`: helpers, including spoken-number parsing ("twenty five" → 25).

### Experimental: FunctionGemma fallback

When the rules don't recognise a sentence, Tuxie can ask Google's
[FunctionGemma 270M](https://huggingface.co/google/functiongemma-270m-it) which
action to take. It is **off by default**: untrained for Tuxie, it often picks
the wrong action (in testing, "kill firefox" became "shut down") and takes
4-12 s on a laptop CPU. Google recommends fine-tuning it first. To try it:

```sh
mkdir -p ~/.local/share/tuxie/functiongemma && cd ~/.local/share/tuxie/functiongemma
for f in config.json tokenizer.json model.safetensors; do
  curl -fLO https://huggingface.co/unsloth/functiongemma-270m-it/resolve/main/$f
done
tuxie --route "turn the music up a bit"           # see what it picks
tuxie --router ~/.local/share/tuxie/functiongemma  # use it as the fallback
```

### Adding a command

1. Add a variant to `Intent` in `src/commands.rs`.
2. Match it in `parse()`, e.g. `if has("joke") { return Intent::Joke; }`.
3. Handle it in `Assistant::execute()` in `src/actions.rs`.
4. Add a case to the tests, then run `cargo test`.
