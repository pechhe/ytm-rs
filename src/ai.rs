//! Describe a smart playlist in plain words, with Apple's on-device language model
//! (macOS 26 on, with Apple Intelligence on). The model is reached through the Swift
//! bridge built by build.rs (macos/ai/YtmAI.swift); it answers with a recipe that
//! `ytm_core::recipe` turns into a smart playlist or a series. Elsewhere, or built
//! without the bridge, it's unavailable and the rules are edited by hand.

use ytm_core::recipe::Recipe;
use ytm_core::smart_playlist::Library;

/// Why the model can't be used, by the bridge's reason.
// Only the Mac's bridge gives the reasons past the first.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unavailable {
    /// Not macOS, or macOS before 26, or built without the bridge.
    Platform,
    /// This Mac can't run Apple Intelligence.
    Device,
    /// Apple Intelligence is off in System Settings.
    NotEnabled,
    /// The model is still downloading.
    NotReady,
    Other,
}

pub fn availability() -> Result<(), Unavailable> {
    #[cfg(ytm_ai)]
    {
        // SAFETY: the bridge returns a string it allocated, freed with its own free.
        let answer = unsafe {
            let p = bridge::ytm_ai_availability();
            if p.is_null() {
                return Err(Unavailable::Other);
            }
            let s = std::ffi::CStr::from_ptr(p).to_string_lossy().into_owned();
            bridge::ytm_ai_free(p);
            s
        };
        match answer.as_str() {
            "available" => Ok(()),
            "unavailable:old_os" => Err(Unavailable::Platform),
            "unavailable:device" => Err(Unavailable::Device),
            "unavailable:not_enabled" => Err(Unavailable::NotEnabled),
            "unavailable:not_ready" => Err(Unavailable::NotReady),
            _ => Err(Unavailable::Other),
        }
    }
    #[cfg(not(ytm_ai))]
    Err(Unavailable::Platform)
}

/// What a description came to: the recipe, and the library questions the model asked
/// on the way (for the log).
pub struct Described {
    pub recipe: Recipe,
    pub asked: Vec<String>,
}

/// Ask the model for a recipe for `prompt`, its tools answered from `library`. Blocks for
/// a few seconds: run it off the UI thread.
pub fn describe(prompt: &str, library: Library, now: i64) -> Result<Described, String> {
    // Dev hook: YTM_RECIPE=<recipe JSON> answers in the model's place, grounded and
    // expanded as its answers are: the editor's side of a description, without the model.
    if let Ok(json) = std::env::var("YTM_RECIPE") {
        let recipe: Recipe = serde_json::from_str(&json).map_err(|e| e.to_string())?;
        return Ok(Described { recipe: recipe.grounded(prompt, &library), asked: Vec::new() });
    }
    #[cfg(ytm_ai)]
    {
        bridge::describe(prompt, library, now)
    }
    #[cfg(not(ytm_ai))]
    {
        let _ = (prompt, library, now);
        Err("unavailable".to_owned())
    }
}

#[cfg(ytm_ai)]
mod bridge {
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::sync::Mutex;

    use super::Described;
    use ytm_core::recipe::{self, Recipe};

    const MAX_TOOL_CALLS: usize = 4;

    type ToolCallback = extern "C" fn(*mut c_void, *const c_char, *const c_char) -> *mut c_char;
    type FreeCallback = extern "C" fn(*mut c_char);

    unsafe extern "C" {
        pub fn ytm_ai_availability() -> *mut c_char;
        pub fn ytm_ai_free(p: *mut c_char);
        fn ytm_ai_generate(instructions: *const c_char, prompt: *const c_char, context: *mut c_void, tool: ToolCallback, release: FreeCallback) -> *mut c_char;
    }

    /// What the tools answer from, for one description.
    struct Library {
        lib: super::Library,
        now: i64,
        asked: Mutex<Vec<String>>,
    }

    extern "C" fn tool(context: *mut c_void, name: *const c_char, args: *const c_char) -> *mut c_char {
        // SAFETY: `context` is the `Library` `describe` keeps alive until the bridge returns;
        // the strings are the bridge's, valid for this call.
        let (library, name, args) = unsafe {
            (&*(context as *const Library), CStr::from_ptr(name).to_string_lossy().into_owned(), CStr::from_ptr(args).to_string_lossy().into_owned())
        };
        // The model's whole context is 4096 tokens, and it can go on asking: past a few
        // questions the bridge stops it and asks again without tools, given the facts.
        let asked = library.asked.lock().unwrap().len();
        let answer = if name == "facts" {
            recipe::library_facts(&library.lib, library.now)
        } else if asked >= MAX_TOOL_CALLS {
            r#"{"stop":true}"#.to_owned()
        } else {
            recipe::answer_tool(&name, &args, &library.lib, library.now)
        };
        log::info!("describe: tool {name}({args}) -> {answer}");
        library.asked.lock().unwrap().push(format!("{name}({args}) -> {answer}"));
        CString::new(answer).unwrap_or_default().into_raw()
    }

    extern "C" fn release(p: *mut c_char) {
        if !p.is_null() {
            // SAFETY: made by `CString::into_raw` in `tool`.
            drop(unsafe { CString::from_raw(p) });
        }
    }

    /// Answers asked for in all: a recipe that can't be used as it stands (see
    /// `Recipe::problem`) is asked for again, the model's answers varying from one to the next.
    const ATTEMPTS: usize = 3;

    pub fn describe(prompt: &str, lib: super::Library, now: i64) -> Result<Described, String> {
        let mut library = Library { lib, now, asked: Mutex::new(Vec::new()) };
        let mut last = Err("no answer".to_owned());
        for _ in 0..ATTEMPTS {
            last = generate(prompt, &library);
            match &last {
                Ok(recipe) => match recipe.problem(prompt, now) {
                    Some(why) => log::info!("describe: asking again: {why}"),
                    None => break,
                },
                Err(_) => break,
            }
            library.asked.get_mut().unwrap().clear();
        }
        let asked = library.asked.into_inner().unwrap_or_default();
        last.map(|recipe| Described { recipe, asked })
    }

    fn generate(prompt: &str, library: &Library) -> Result<Recipe, String> {
        let now = library.now;
        let instructions = CString::new(recipe::instructions(now)).map_err(|e| e.to_string())?;
        let prompt = CString::new(prompt).map_err(|e| e.to_string())?;
        // SAFETY: the pointers outlive the call, which blocks until the model has answered.
        let answer = unsafe {
            let p = ytm_ai_generate(instructions.as_ptr(), prompt.as_ptr(), library as *const Library as *mut c_void, tool, release);
            if p.is_null() {
                return Err("no answer".to_owned());
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            ytm_ai_free(p);
            s
        };
        log::info!("describe: answer {answer}");
        let v: serde_json::Value = serde_json::from_str(&answer).map_err(|e| e.to_string())?;
        if let Some(e) = v["error"].as_str() {
            log::warn!("describe failed: {e}; asked {:?}", library.asked.lock().unwrap());
            return Err(e.to_owned());
        }
        let recipe: Recipe = serde_json::from_value(v["recipe"].clone()).map_err(|e| e.to_string())?;
        Ok(recipe.grounded(&prompt.to_string_lossy(), &library.lib))
    }
}

#[cfg(test)]
mod tests {
    use ytm_core::recipe::Built;
    use ytm_core::smart_playlist::parse_date_start;

    /// The real model, on this Mac: `cargo test describe_seasons -- --ignored --nocapture`.
    #[test]
    #[ignore = "runs Apple's on-device model"]
    fn describe_seasons() {
        let _ = env_logger::builder().is_test(true).filter_level(log::LevelFilter::Info).try_init();
        if super::availability().is_err() {
            eprintln!("model unavailable: {:?}", super::availability());
            return;
        }
        let now = parse_date_start("2026-02-10").unwrap();
        let liked = ["2025-01-20", "2025-04-02", "2025-07-15", "2025-10-30", "2025-12-24", "2026-01-30"];
        let tracks = liked
            .iter()
            .enumerate()
            .map(|(i, d)| ytm_core::library_db::TrackRecord {
                video_id: format!("v{i}"),
                title: format!("Song {i}"),
                artist: "Artist".into(),
                album: None,
                duration_secs: None,
                art_url: None,
                is_upload: false,
                liked_at: parse_date_start(d),
                loved_at: None,
                first_seen_at: 0,
                play_count: 0,
                skip_count: 0,
                last_played_at: None,
                release_year: None,
                bpm: None,
                musical_key: None,
                beat_offset_ms: None,
                outro_cue_ms: None,
                intro_cue_ms: None,
                source: "ytm".into(),
                spotify_uri: None,
                first_played_at: None,
                album_id: None,
                artist_id: None,
                first_artist: None,
                energy: None,
                bass: None,
            })
            .collect::<Vec<_>>();
        let prompt = "a playlist which captures liked songs for winter 2026, and when spring 2026 comes along a new one, and the same going back in time";
        let runs: usize = std::env::var("YTM_AI_RUNS").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
        for _ in 0..runs {
            let started = std::time::Instant::now();
            let d = super::describe(prompt, ytm_core::smart_playlist::Library::of_tracks(tracks.clone()), now).expect("the model answers");
            eprintln!("{:.1}s, asked {:#?}\nrecipe {:#?}", started.elapsed().as_secs_f32(), d.asked, d.recipe);
            let Ok(Built::Series(s)) = d.recipe.build("series-test", now) else { panic!("not a series: {:?}", d.recipe) };
            let names: Vec<String> = s.expand(&tracks, now).unwrap().into_iter().map(|p| p.name).collect();
            eprintln!("RESULT {:?} {names:?}", d.recipe.series.as_ref().map(|s| &s.start_month));
            assert_eq!(names.first().map(String::as_str), Some("Winter 2026 · Liked"), "{names:?}");
            // Dec 2025-Feb 2026 back to Dec 2024-Feb 2025, which holds the earliest like.
            assert_eq!(names, ["Winter 2026 · Liked", "Autumn 2025 · Liked", "Summer 2025 · Liked", "Spring 2025 · Liked", "Winter 2025 · Liked"]);
        }
    }
}
