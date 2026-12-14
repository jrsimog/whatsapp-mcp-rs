use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// Default browser selection (`auto` prefers installed Chromium-family browsers, then Firefox/Safari/system).
pub const DEFAULT_BROWSER: &str = "auto";

/// Requested browser selection mode for opening local pairing or secure-unlock windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserChoice {
    #[default]
    Auto,
    Chrome,
    Chromium,
    Brave,
    Edge,
    Firefox,
    Safari,
    System,
}

impl BrowserChoice {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "auto" => Ok(Self::Auto),
            "chrome" | "google-chrome" | "google-chrome-stable" => Ok(Self::Chrome),
            "chromium" | "chromium-browser" => Ok(Self::Chromium),
            "brave" | "brave-browser" => Ok(Self::Brave),
            "edge" | "msedge" | "microsoft-edge" => Ok(Self::Edge),
            "firefox" | "firefox-esr" => Ok(Self::Firefox),
            "safari" => Ok(Self::Safari),
            "system" | "default" | "xdg-open" => Ok(Self::System),
            other => Err(AppError::Validation(format!(
                "unsupported browser '{other}': expected auto, chrome, chromium, brave, edge, firefox, safari, or system"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Chrome => "chrome",
            Self::Chromium => "chromium",
            Self::Brave => "brave",
            Self::Edge => "edge",
            Self::Firefox => "firefox",
            Self::Safari => "safari",
            Self::System => "system",
        }
    }
}

/// Concrete browser family controlling window launch arguments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserEngine {
    Chromium,
    Firefox,
    Safari,
    System,
}

impl BrowserEngine {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chromium => "chromium",
            Self::Firefox => "firefox",
            Self::Safari => "safari",
            Self::System => "system",
        }
    }
}

/// Detected browser binary paired with its logical family and launch engine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedBrowser {
    pub choice: BrowserChoice,
    pub engine: BrowserEngine,
    pub binary: PathBuf,
}

struct CandidateSpec {
    choice: BrowserChoice,
    engine: BrowserEngine,
    abs_paths: &'static [&'static str],
    path_names: &'static [&'static str],
}

fn candidate_specs() -> &'static [CandidateSpec] {
    #[cfg(target_os = "macos")]
    {
        &[
            CandidateSpec {
                choice: BrowserChoice::Chrome,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"],
                path_names: &["google-chrome"],
            },
            CandidateSpec {
                choice: BrowserChoice::Brave,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/Applications/Brave Browser.app/Contents/MacOS/Brave Browser"],
                path_names: &["brave-browser"],
            },
            CandidateSpec {
                choice: BrowserChoice::Edge,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge"],
                path_names: &["microsoft-edge"],
            },
            CandidateSpec {
                choice: BrowserChoice::Chromium,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/Applications/Chromium.app/Contents/MacOS/Chromium"],
                path_names: &["chromium"],
            },
            CandidateSpec {
                choice: BrowserChoice::Firefox,
                engine: BrowserEngine::Firefox,
                abs_paths: &["/Applications/Firefox.app/Contents/MacOS/firefox"],
                path_names: &["firefox"],
            },
            CandidateSpec {
                choice: BrowserChoice::Safari,
                engine: BrowserEngine::Safari,
                abs_paths: &["/Applications/Safari.app/Contents/MacOS/Safari"],
                path_names: &[],
            },
        ]
    }
    #[cfg(target_os = "windows")]
    {
        &[
            CandidateSpec {
                choice: BrowserChoice::Chrome,
                engine: BrowserEngine::Chromium,
                abs_paths: &[
                    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
                    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
                ],
                path_names: &["chrome.exe"],
            },
            CandidateSpec {
                choice: BrowserChoice::Brave,
                engine: BrowserEngine::Chromium,
                abs_paths: &[r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"],
                path_names: &["brave.exe"],
            },
            CandidateSpec {
                choice: BrowserChoice::Edge,
                engine: BrowserEngine::Chromium,
                abs_paths: &[
                    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
                    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
                ],
                path_names: &["msedge.exe"],
            },
            CandidateSpec {
                choice: BrowserChoice::Firefox,
                engine: BrowserEngine::Firefox,
                abs_paths: &[
                    r"C:\Program Files\Mozilla Firefox\firefox.exe",
                    r"C:\Program Files (x86)\Mozilla Firefox\firefox.exe",
                ],
                path_names: &["firefox.exe"],
            },
        ]
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        &[
            CandidateSpec {
                choice: BrowserChoice::Chrome,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/usr/bin/google-chrome-stable", "/usr/bin/google-chrome"],
                path_names: &["google-chrome-stable", "google-chrome"],
            },
            CandidateSpec {
                choice: BrowserChoice::Brave,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/usr/bin/brave-browser", "/snap/bin/brave"],
                path_names: &["brave-browser", "brave"],
            },
            CandidateSpec {
                choice: BrowserChoice::Edge,
                engine: BrowserEngine::Chromium,
                abs_paths: &["/usr/bin/microsoft-edge", "/usr/bin/microsoft-edge-stable"],
                path_names: &["microsoft-edge", "microsoft-edge-stable"],
            },
            CandidateSpec {
                choice: BrowserChoice::Chromium,
                engine: BrowserEngine::Chromium,
                abs_paths: &[
                    "/usr/bin/chromium",
                    "/usr/bin/chromium-browser",
                    "/snap/bin/chromium",
                ],
                path_names: &["chromium", "chromium-browser"],
            },
            CandidateSpec {
                choice: BrowserChoice::Firefox,
                engine: BrowserEngine::Firefox,
                abs_paths: &[
                    "/usr/bin/firefox",
                    "/usr/bin/firefox-esr",
                    "/snap/bin/firefox",
                ],
                path_names: &["firefox", "firefox-esr"],
            },
        ]
    }
}

/// Probes standard OS installation paths and `PATH` for installed desktop browsers.
pub fn detect_installed_browsers() -> Vec<ResolvedBrowser> {
    let path_env = std::env::var_os("PATH");
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    for spec in candidate_specs() {
        for raw in spec.abs_paths {
            let p = PathBuf::from(raw);
            if p.is_file() {
                let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                if seen.insert(key) {
                    found.push(ResolvedBrowser {
                        choice: spec.choice,
                        engine: spec.engine,
                        binary: p,
                    });
                }
            }
        }
        if let Some(ref paths) = path_env {
            for dir in std::env::split_paths(paths) {
                for name in spec.path_names {
                    let p = dir.join(name);
                    if p.is_file() {
                        let key = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
                        if seen.insert(key) {
                            found.push(ResolvedBrowser {
                                choice: spec.choice,
                                engine: spec.engine,
                                binary: p,
                            });
                        }
                    }
                }
            }
        }
    }

    found
}

fn system_opener() -> ResolvedBrowser {
    #[cfg(target_os = "macos")]
    let binary = PathBuf::from("open");
    #[cfg(target_os = "windows")]
    let binary = PathBuf::from("cmd");
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let binary = PathBuf::from("xdg-open");

    ResolvedBrowser {
        choice: BrowserChoice::System,
        engine: BrowserEngine::System,
        binary,
    }
}

fn infer_engine_from_path(choice: BrowserChoice, bin: &Path) -> BrowserEngine {
    match choice {
        BrowserChoice::Chrome
        | BrowserChoice::Chromium
        | BrowserChoice::Brave
        | BrowserChoice::Edge => BrowserEngine::Chromium,
        BrowserChoice::Firefox => BrowserEngine::Firefox,
        BrowserChoice::Safari => BrowserEngine::Safari,
        BrowserChoice::System => BrowserEngine::System,
        BrowserChoice::Auto => {
            let fname = bin
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if fname.contains("safari") {
                BrowserEngine::Safari
            } else if fname.contains("firefox")
                || fname.contains("librewolf")
                || fname.contains("zen")
            {
                BrowserEngine::Firefox
            } else if fname == "xdg-open" || fname == "open" {
                BrowserEngine::System
            } else {
                BrowserEngine::Chromium
            }
        }
    }
}

/// Resolves which browser binary and launch mode to use.
pub fn resolve_browser(
    choice: BrowserChoice,
    explicit_bin: Option<&Path>,
) -> AppResult<ResolvedBrowser> {
    if let Some(bin) = explicit_bin {
        if !bin.is_file() {
            return Err(AppError::Validation(format!(
                "browser binary not found at '{}'",
                bin.display()
            )));
        }
        let engine = infer_engine_from_path(choice, bin);
        return Ok(ResolvedBrowser {
            choice,
            engine,
            binary: bin.to_path_buf(),
        });
    }

    if choice == BrowserChoice::System {
        return Ok(system_opener());
    }

    let installed = detect_installed_browsers();
    if choice == BrowserChoice::Auto {
        if let Some(first) = installed.into_iter().next() {
            return Ok(first);
        }
        return Ok(system_opener());
    }

    installed
        .into_iter()
        .find(|b| b.choice == choice)
        .ok_or_else(|| {
            AppError::Validation(format!(
                "requested browser '{}' was not found on this machine; run `whatsapp-mcp-rs browsers` or pass `--browser-bin`",
                choice.as_str()
            ))
        })
}

/// Pure launch specification `(program, args)` for opening a local URL in a resolved browser.
pub fn build_launch_spec(
    resolved: &ResolvedBrowser,
    url: &str,
    width: u32,
    height: u32,
) -> (PathBuf, Vec<String>) {
    match resolved.engine {
        BrowserEngine::Chromium => (
            resolved.binary.clone(),
            vec![
                format!("--app={url}"),
                format!("--window-size={width},{height}"),
                "--no-first-run".to_string(),
            ],
        ),
        BrowserEngine::Firefox => (
            resolved.binary.clone(),
            vec!["--new-window".to_string(), url.to_string()],
        ),
        BrowserEngine::Safari => (
            PathBuf::from("open"),
            vec!["-a".to_string(), "Safari".to_string(), url.to_string()],
        ),
        BrowserEngine::System => {
            #[cfg(target_os = "windows")]
            {
                (
                    resolved.binary.clone(),
                    vec![
                        "/C".to_string(),
                        "start".to_string(),
                        "".to_string(),
                        url.to_string(),
                    ],
                )
            }
            #[cfg(not(target_os = "windows"))]
            {
                (resolved.binary.clone(), vec![url.to_string()])
            }
        }
    }
}

fn spawn_detached(program: &Path, args: &[String]) -> Result<(), String> {
    Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{}: {e}", program.display()))
}

/// Opens a local pairing or unlock URL using the configured browser (with system fallback in `auto` mode).
pub fn open_browser_window(
    url: &str,
    width: u32,
    height: u32,
    choice: BrowserChoice,
    explicit_bin: Option<&Path>,
) -> Result<String, String> {
    let resolved = resolve_browser(choice, explicit_bin).map_err(|e| e.to_string())?;
    let (program, args) = build_launch_spec(&resolved, url, width, height);
    match spawn_detached(&program, &args) {
        Ok(()) => Ok(format!(
            "{} ({})",
            resolved.choice.as_str(),
            program.display()
        )),
        Err(primary_err)
            if choice == BrowserChoice::Auto && resolved.engine != BrowserEngine::System =>
        {
            let fallback = system_opener();
            let (fb_prog, fb_args) = build_launch_spec(&fallback, url, width, height);
            spawn_detached(&fb_prog, &fb_args)
                .map(|()| format!("system ({})", fb_prog.display()))
                .map_err(|fb_err| format!("{primary_err}; fallback failed: {fb_err}"))
        }
        Err(err) => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_choice_parses_known_aliases_and_rejects_unknown() {
        assert_eq!(BrowserChoice::parse("").unwrap(), BrowserChoice::Auto);
        assert_eq!(BrowserChoice::parse("AUTO").unwrap(), BrowserChoice::Auto);
        assert_eq!(
            BrowserChoice::parse("google-chrome").unwrap(),
            BrowserChoice::Chrome
        );
        assert_eq!(
            BrowserChoice::parse("brave-browser").unwrap(),
            BrowserChoice::Brave
        );
        assert_eq!(BrowserChoice::parse("msedge").unwrap(), BrowserChoice::Edge);
        assert_eq!(
            BrowserChoice::parse("chromium-browser").unwrap(),
            BrowserChoice::Chromium
        );
        assert_eq!(
            BrowserChoice::parse("firefox-esr").unwrap(),
            BrowserChoice::Firefox
        );
        assert_eq!(
            BrowserChoice::parse("safari").unwrap(),
            BrowserChoice::Safari
        );
        assert_eq!(
            BrowserChoice::parse("xdg-open").unwrap(),
            BrowserChoice::System
        );
        assert!(BrowserChoice::parse("netscape").is_err());
    }

    #[test]
    fn resolve_browser_fails_fast_on_missing_explicit_binary() {
        let missing = Path::new("/nonexistent/path/to/browser-bin-12345");
        let err = resolve_browser(BrowserChoice::Auto, Some(missing)).unwrap_err();
        assert!(err.to_string().contains("not found"));
    }

    #[test]
    fn resolve_browser_infers_engine_from_explicit_binary_filename() {
        let dir = tempfile::tempdir().unwrap();
        let ff = dir.path().join("firefox-nightly");
        std::fs::write(&ff, b"").unwrap();
        let resolved = resolve_browser(BrowserChoice::Auto, Some(&ff)).unwrap();
        assert_eq!(resolved.engine, BrowserEngine::Firefox);

        let brave = dir.path().join("brave-browser");
        std::fs::write(&brave, b"").unwrap();
        let resolved_brave = resolve_browser(BrowserChoice::Auto, Some(&brave)).unwrap();
        assert_eq!(resolved_brave.engine, BrowserEngine::Chromium);
    }

    #[test]
    fn build_launch_spec_formats_chromium_and_firefox_arguments() {
        let chromium = ResolvedBrowser {
            choice: BrowserChoice::Brave,
            engine: BrowserEngine::Chromium,
            binary: PathBuf::from("/usr/bin/brave-browser"),
        };
        let (prog, args) =
            build_launch_spec(&chromium, "http://127.0.0.1:18785/qr?token=abc", 380, 520);
        assert_eq!(prog, PathBuf::from("/usr/bin/brave-browser"));
        assert_eq!(
            args,
            vec![
                "--app=http://127.0.0.1:18785/qr?token=abc",
                "--window-size=380,520",
                "--no-first-run"
            ]
        );

        let firefox = ResolvedBrowser {
            choice: BrowserChoice::Firefox,
            engine: BrowserEngine::Firefox,
            binary: PathBuf::from("/usr/bin/firefox"),
        };
        let (ff_prog, ff_args) = build_launch_spec(
            &firefox,
            "http://127.0.0.1:18785/unlock?token=xyz",
            400,
            480,
        );
        assert_eq!(ff_prog, PathBuf::from("/usr/bin/firefox"));
        assert_eq!(
            ff_args,
            vec!["--new-window", "http://127.0.0.1:18785/unlock?token=xyz"]
        );
    }
}
