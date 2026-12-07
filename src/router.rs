//! Fallback command understanding with Google's FunctionGemma (270M).
//!
//! When the keyword rules in `commands.rs` don't recognise a sentence, the
//! sentence is given to FunctionGemma together with a description of Tuxie's
//! actions ("tools"). The model answers with function calls such as
//! `call:get_weather{location:<escape>Philadelphia<escape>}`, which are turned
//! into [`Intent`]s. Anything it gets wrong is still limited to these tools.
//!
//! The model folder holds `config.json`, `tokenizer.json` and
//! `model.safetensors` from `google/functiongemma-270m-it` (or a mirror).

use std::path::Path;

use candle_core::{DType, Device, Tensor};
use candle_nn::VarBuilder;
use candle_transformers::models::gemma3::{Config, Model};
use tokenizers::Tokenizer;

use crate::commands::{self, Intent, Level, Target, Volume};
use crate::desktop::{MediaCommand, PowerAction};

struct Param {
    name: &'static str,
    description: &'static str,
    kind: &'static str,
    options: &'static [&'static str],
}

struct Tool {
    name: &'static str,
    description: &'static str,
    params: &'static [Param],
    required: &'static [&'static str],
}

const fn p(name: &'static str, description: &'static str) -> Param {
    Param {
        name,
        description,
        kind: "STRING",
        options: &[],
    }
}

const fn choice(
    name: &'static str,
    description: &'static str,
    options: &'static [&'static str],
) -> Param {
    Param {
        name,
        description,
        kind: "STRING",
        options,
    }
}

const fn int(name: &'static str, description: &'static str) -> Param {
    Param {
        name,
        description,
        kind: "INTEGER",
        options: &[],
    }
}

/// What Tuxie can do, as the model sees it. Keep descriptions short: every
/// word here is read by the model on every request.
const TOOLS: &[Tool] = &[
    Tool {
        name: "open_app",
        description: "Opens or switches to an application, folder or website, e.g. Spotify, Firefox, YouTube, Downloads.",
        params: &[p("name", "The app, folder or website name")],
        required: &["name"],
    },
    Tool {
        name: "close_app",
        description: "Closes an application.",
        params: &[p("name", "The app name")],
        required: &["name"],
    },
    Tool {
        name: "get_weather",
        description: "Gets the weather forecast: temperature, rain, snow.",
        params: &[
            p("location", "City name, e.g. Philadelphia. Empty if not mentioned"),
            choice("day", "Which day", &["today", "tomorrow"]),
        ],
        required: &[],
    },
    Tool {
        name: "web_search",
        description: "Searches the web. Use for questions and facts no other function answers.",
        params: &[p("query", "What to search for")],
        required: &["query"],
    },
    Tool {
        name: "youtube_search",
        description: "Searches YouTube for videos or music.",
        params: &[p("query", "What to search for")],
        required: &["query"],
    },
    Tool {
        name: "media_control",
        description: "Controls the music or video that is playing.",
        params: &[choice("action", "What to do", &["play", "pause", "next", "previous"])],
        required: &["action"],
    },
    Tool {
        name: "set_timer",
        description: "Sets a timer or reminder.",
        params: &[
            p("duration", "How long, e.g. 10 minutes"),
            p("reminder", "What to remind about, if anything"),
        ],
        required: &["duration"],
    },
    Tool {
        name: "set_volume",
        description: "Changes the sound volume.",
        params: &[
            choice("action", "What to do", &["up", "down", "mute", "unmute", "set"]),
            int("percent", "Volume level for set"),
        ],
        required: &["action"],
    },
    Tool {
        name: "set_brightness",
        description: "Changes the screen brightness.",
        params: &[choice("action", "What to do", &["up", "down", "set"]), int("percent", "Level for set")],
        required: &["action"],
    },
    Tool {
        name: "toggle_device",
        description: "Turns Wi-Fi or Bluetooth on or off, or checks the connection.",
        params: &[choice("device", "Which device", &["wifi", "bluetooth"]), choice("state", "Desired state", &["on", "off", "status"])],
        required: &["device", "state"],
    },
    Tool { name: "get_time", description: "Tells the current time.", params: &[], required: &[] },
    Tool { name: "get_date", description: "Tells today's date.", params: &[], required: &[] },
    Tool { name: "battery_status", description: "Tells the battery level.", params: &[], required: &[] },
    Tool { name: "lock_screen", description: "Locks the screen.", params: &[], required: &[] },
    Tool { name: "tell_joke", description: "Tells a joke.", params: &[], required: &[] },
    Tool {
        name: "power",
        description: "Shuts down, restarts, suspends or logs out of the computer.",
        params: &[choice("action", "What to do", &["shutdown", "restart", "sleep", "logout"])],
        required: &["action"],
    },
];

/// Renders the developer turn exactly as FunctionGemma's chat template does.
fn developer_prompt() -> String {
    let esc = |s: &str| format!("<escape>{s}<escape>");
    let mut out = String::from(
        "<bos><start_of_turn>developer\nYou are a model that can do function calling with the following functions",
    );
    for tool in TOOLS {
        out.push_str("<start_function_declaration>declaration:");
        out.push_str(tool.name);
        out.push_str(&format!("{{description:{}", esc(tool.description)));
        if !tool.params.is_empty() {
            let mut params: Vec<&Param> = tool.params.iter().collect();
            params.sort_by_key(|p| p.name);
            let props: Vec<String> = params
                .iter()
                .map(|p| {
                    let mut s = format!("{}:{{description:{}", p.name, esc(p.description));
                    if !p.options.is_empty() {
                        let opts: Vec<String> = p.options.iter().map(|o| esc(o)).collect();
                        s.push_str(&format!(",enum:[{}]", opts.join(",")));
                    }
                    s.push_str(&format!(",type:{}}}", esc(p.kind)));
                    s
                })
                .collect();
            out.push_str(&format!(
                ",parameters:{{properties:{{{}}},",
                props.join(",")
            ));
            if !tool.required.is_empty() {
                let req: Vec<String> = tool.required.iter().map(|r| esc(r)).collect();
                out.push_str(&format!("required:[{}],", req.join(",")));
            }
            out.push_str(&format!("type:{}}}", esc("OBJECT")));
        }
        out.push_str("}<end_function_declaration>");
    }
    out.push_str("<end_of_turn>\n");
    out
}

/// One function call from the model.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub name: String,
    pub args: Vec<(String, String)>,
}

impl Call {
    fn arg(&self, key: &str) -> Option<&str> {
        self.args
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    }
}

/// Parses `<start_function_call>call:name{key:<escape>value<escape>,n:5}<end_function_call>...`.
pub fn parse_calls(output: &str) -> Vec<Call> {
    let mut calls = Vec::new();
    let mut rest = output;
    while let Some(i) = rest.find("call:") {
        rest = &rest[i + 5..];
        let Some(brace) = rest.find('{') else { break };
        let name = rest[..brace].trim().to_string();
        rest = &rest[brace + 1..];
        let mut args = Vec::new();
        loop {
            rest = rest.trim_start_matches([',', ' ']);
            if rest.starts_with('}') || rest.is_empty() {
                rest = rest.get(1..).unwrap_or("");
                break;
            }
            let Some(colon) = rest.find(':') else { break };
            let key = rest[..colon].trim().to_string();
            rest = &rest[colon + 1..];
            let value = if let Some(v) = rest.strip_prefix("<escape>") {
                let end = v.find("<escape>").unwrap_or(v.len());
                rest = v.get(end + 8..).unwrap_or("");
                v[..end].to_string()
            } else {
                let end = rest.find([',', '}']).unwrap_or(rest.len());
                let v = rest[..end].to_string();
                rest = &rest[end..];
                v
            };
            args.push((key, value));
        }
        if !name.is_empty() {
            calls.push(Call { name, args });
        }
    }
    calls
}

/// Turns a model call into one of Tuxie's intents. Unknown tools or missing
/// arguments give `None`, so a confused model can't do anything unexpected.
pub fn to_intent(call: &Call) -> Option<Intent> {
    let percent = || {
        call.arg("percent")
            .and_then(|p| p.trim_end_matches('%').parse::<u32>().ok())
    };
    let level = |action: &str| match action {
        "up" => Some(Level::Up),
        "down" => Some(Level::Down),
        "set" => percent().map(Level::Set),
        _ => None,
    };
    Some(match call.name.as_str() {
        "open_app" => Intent::Open {
            target: commands::clean(call.arg("name")?),
            new_window: false,
        },
        "close_app" => Intent::Close(Target::App(commands::clean(call.arg("name")?))),
        "get_weather" => Intent::Weather {
            place: call.arg("location").map(str::to_string),
            tomorrow: call.arg("day") == Some("tomorrow"),
        },
        "web_search" => Intent::Search(call.arg("query")?.to_string()),
        "youtube_search" => Intent::YouTube(call.arg("query")?.to_string()),
        "media_control" => Intent::Media(match call.arg("action")? {
            "play" => MediaCommand::Play,
            "pause" => MediaCommand::Pause,
            "next" => MediaCommand::Next,
            "previous" => MediaCommand::Previous,
            _ => return None,
        }),
        "set_timer" => {
            // Reuse the rule parser for the duration: "10 minutes", "an hour".
            match commands::parse(&format!("set a timer for {}", call.arg("duration")?)) {
                Intent::Timer {
                    seconds, spoken, ..
                } => Intent::Timer {
                    seconds,
                    spoken,
                    reminder: call.arg("reminder").map(str::to_string),
                },
                _ => return None,
            }
        }
        "set_volume" => Intent::Volume(match call.arg("action")? {
            "mute" => Volume::Mute,
            "unmute" => Volume::Unmute,
            a => Volume::Change(level(a)?),
        }),
        "set_brightness" => Intent::Brightness(level(call.arg("action")?)?),
        "toggle_device" => match (call.arg("device")?, call.arg("state")?) {
            ("wifi", "status") => Intent::WifiStatus,
            ("wifi", s) => Intent::Wifi(s == "on"),
            ("bluetooth", "on") => Intent::Bluetooth(true),
            ("bluetooth", "off") => Intent::Bluetooth(false),
            _ => return None,
        },
        "get_time" => Intent::Time,
        "get_date" => Intent::Date,
        "battery_status" => Intent::Battery,
        "lock_screen" => Intent::Lock,
        "tell_joke" => Intent::Joke,
        "power" => match call.arg("action")? {
            "sleep" => Intent::Suspend,
            a => Intent::Power {
                action: match a {
                    "shutdown" => PowerAction::Shutdown,
                    "restart" => PowerAction::Restart,
                    "logout" => PowerAction::Logout,
                    _ => return None,
                },
                confirmed: false,
            },
        },
        _ => return None,
    })
}

pub struct Router {
    model: Model,
    tokenizer: Tokenizer,
    prompt: String,
    stop: Vec<u32>,
}

impl Router {
    pub fn load(dir: &Path) -> Result<Self, String> {
        let err =
            |what: &str, e: &dyn std::fmt::Display| format!("{what} ({}): {e}", dir.display());
        let device = Device::Cpu;
        let mut raw: serde_json::Value = std::fs::read_to_string(dir.join("config.json"))
            .map_err(|e| err("can't read config.json", &e))
            .and_then(|s| serde_json::from_str(&s).map_err(|e| err("bad config.json", &e)))?;
        // Newer config files name this key with a leading underscore.
        if raw.get("sliding_window_pattern").is_none() {
            let pattern = raw
                .get("_sliding_window_pattern")
                .cloned()
                .unwrap_or(6.into());
            raw["sliding_window_pattern"] = pattern;
        }
        // Prompts are short; a smaller limit keeps the attention cache small.
        raw["max_position_embeddings"] = 4096.into();
        let config: Config =
            serde_json::from_value(raw).map_err(|e| err("unsupported config.json", &e))?;
        let tokenizer = Tokenizer::from_file(dir.join("tokenizer.json"))
            .map_err(|e| err("can't load tokenizer.json", &e))?;
        // Safety: the file is memory-mapped; it must not be modified while Tuxie runs.
        let vb = unsafe {
            VarBuilder::from_mmaped_safetensors(
                &[dir.join("model.safetensors")],
                DType::F32,
                &device,
            )
        }
        .map_err(|e| err("can't load model.safetensors", &e))?;
        let model = Model::new(false, &config, vb).map_err(|e| err("not a Gemma 3 model", &e))?;
        let stop = ["<end_of_turn>", "<start_function_response>", "<eos>"]
            .iter()
            .filter_map(|t| tokenizer.token_to_id(t))
            .collect();
        Ok(Self {
            model,
            tokenizer,
            prompt: developer_prompt(),
            stop,
        })
    }

    /// Asks the model which tools to use for `text`. Empty if it picked none.
    pub fn route(&mut self, text: &str) -> Vec<Intent> {
        match self.generate(text) {
            Ok(output) => parse_calls(&output).iter().filter_map(to_intent).collect(),
            Err(e) => {
                eprintln!("warning: FunctionGemma failed: {e}");
                Vec::new()
            }
        }
    }

    /// Runs the model and returns its raw answer (for `--verbose` and debugging).
    pub fn generate(&mut self, text: &str) -> Result<String, String> {
        let prompt = format!(
            "{}<start_of_turn>user\n{}<end_of_turn>\n<start_of_turn>model\n",
            self.prompt,
            text.trim()
        );
        let ids = self
            .tokenizer
            .encode(prompt, false)
            .map_err(|e| e.to_string())?
            .get_ids()
            .to_vec();
        self.model.clear_kv_cache();
        let device = Device::Cpu;
        let mut output = Vec::new();
        let mut input = ids.clone();
        let mut offset = 0;
        for _ in 0..96 {
            let t = Tensor::new(input.as_slice(), &device)
                .and_then(|t| t.unsqueeze(0))
                .map_err(|e| e.to_string())?;
            let logits = self.model.forward(&t, offset).map_err(|e| e.to_string())?;
            let next = logits
                .squeeze(0)
                .and_then(|l| l.squeeze(0))
                .and_then(|l| l.argmax(0))
                .and_then(|n| n.to_scalar::<u32>())
                .map_err(|e| e.to_string())?;
            offset += input.len();
            if self.stop.contains(&next) {
                break;
            }
            output.push(next);
            input = vec![next];
        }
        self.tokenizer
            .decode(&output, false)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_declarations_like_the_chat_template() {
        let p = developer_prompt();
        assert!(p.starts_with(
            "<bos><start_of_turn>developer\nYou are a model that can do function calling"
        ));
        assert!(p.contains(
            "<start_function_declaration>declaration:get_time{description:<escape>Tells the current time.<escape>}<end_function_declaration>"
        ));
        // Parameters sorted by name, with enums, required list and OBJECT type.
        assert!(p.contains(
            "declaration:get_weather{description:<escape>Gets the weather forecast: temperature, rain, snow.<escape>,parameters:{properties:{day:{description:<escape>Which day<escape>,enum:[<escape>today<escape>,<escape>tomorrow<escape>],type:<escape>STRING<escape>},location:{description:<escape>City name, e.g. Philadelphia. Empty if not mentioned<escape>,type:<escape>STRING<escape>}},type:<escape>OBJECT<escape>}}<end_function_declaration>"
        ));
        assert!(p.ends_with("<end_of_turn>\n"));
    }

    #[test]
    fn parses_model_output() {
        let out = "<start_function_call>call:open_app{name:<escape>Spotify<escape>}<end_function_call>\
                   <start_function_call>call:set_volume{action:<escape>set<escape>,percent:40}<end_function_call>";
        let calls = parse_calls(out);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "open_app");
        assert_eq!(calls[0].arg("name"), Some("Spotify"));
        assert_eq!(calls[1].arg("percent"), Some("40"));
        assert_eq!(
            to_intent(&calls[1]),
            Some(Intent::Volume(Volume::Change(Level::Set(40))))
        );
        assert_eq!(
            to_intent(&calls[0]),
            Some(Intent::Open {
                target: "spotify".into(),
                new_window: false
            })
        );
    }

    #[test]
    fn rejects_unknown_or_incomplete_calls() {
        assert_eq!(
            to_intent(&parse_calls("call:delete_files{path:<escape>/<escape>}")[0]),
            None
        );
        assert_eq!(to_intent(&parse_calls("call:web_search{}")[0]), None);
        assert_eq!(
            to_intent(&parse_calls("call:media_control{action:<escape>explode<escape>}")[0]),
            None
        );
    }

    #[test]
    fn maps_timers_and_weather() {
        let c = &parse_calls(
            "call:set_timer{duration:<escape>10 minutes<escape>,reminder:<escape>call mom<escape>}",
        )[0];
        assert_eq!(
            to_intent(c),
            Some(Intent::Timer {
                seconds: 600,
                spoken: "10 minutes".into(),
                reminder: Some("call mom".into())
            })
        );
        let c = &parse_calls(
            "call:get_weather{day:<escape>tomorrow<escape>,location:<escape>Philly<escape>}",
        )[0];
        assert_eq!(
            to_intent(c),
            Some(Intent::Weather {
                place: Some("Philly".into()),
                tomorrow: true
            })
        );
    }
}
