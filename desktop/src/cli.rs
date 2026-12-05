//! Command-line flags, mostly for screenshots and measurements.

use crate::nav::Section;

pub const USAGE: &str = "kanal [--section NAME] [--play CHANNEL] [--open PATH] [--play-path PATH] [--size WxH] [--fullscreen] [--pip] [--jpg] [--stats] [--quit-after SECS]
                     [--check-login-store]

  --section NAME     open on Forside, Live, Kategorier, Born, Guide, Sog, Konto or Indstillinger
  --play CHANNEL     play a live channel full screen by title (dr1, dr2, ...) once the channels are here
  --open PATH        open DR's page PATH as a detail page (/serier/..., /saeson/..., /episode/...)
  --play-path PATH   open PATH and play its title at once, logged in or not (measurements; the app itself asks
                     for the login first, as DR's apps do)
  --size WxH         window size in logical pixels (default 1280x720)
  --fullscreen       put the window in macOS full screen at start
  --pip              picture in picture as soon as the video plays
  --jpg              ask DR's image server for JPEG instead of WebP
  --stats            print player stats to stderr every 5 s
  --quit-after SECS  quit after SECS seconds (measurements)
  --check-login-store  no window: renew, log out and log in again on the saved login in the real store (as a token
                     renewal, Log ud and a new login do), ending with the login it started with; prints each step
";

#[derive(Clone, Debug, PartialEq)]
pub struct Options {
    pub section: Section,
    pub play: Option<String>,
    pub open: Option<String>,
    pub play_path: Option<String>,
    /// On-demand titles play without the login (set by --play-path)
    pub no_login_gate: bool,
    pub width: f32,
    pub height: f32,
    pub fullscreen: bool,
    pub pip: bool,
    pub jpg: bool,
    pub stats: bool,
    pub quit_after: Option<u64>,
    pub check_login_store: bool,
    pub help: bool,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            section: Section::Forside,
            play: None,
            open: None,
            play_path: None,
            no_login_gate: false,
            width: 1280.0,
            height: 720.0,
            fullscreen: false,
            pip: false,
            jpg: false,
            stats: false,
            quit_after: None,
            check_login_store: false,
            help: false,
        }
    }
}

fn pair<T: std::str::FromStr>(v: &str, sep: char) -> Option<(T, T)> {
    let (a, b) = v.split_once(sep)?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Options, String> {
    let mut o = Options::default();
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().ok_or_else(|| format!("{name} needs a value"));
        match a.as_str() {
            "--section" => {
                let v = val("--section")?;
                o.section = Section::parse(&v).ok_or_else(|| format!("unknown section {v}"))?;
            }
            "--play" => o.play = Some(val("--play")?),
            "--open" => o.open = Some(val("--open")?),
            "--play-path" => {
                o.play_path = Some(val("--play-path")?);
                o.no_login_gate = true;
            }
            "--size" => {
                let v = val("--size")?;
                let (w, h): (f32, f32) = pair(&v, 'x').ok_or_else(|| format!("--size wants WxH, got {v}"))?;
                (o.width, o.height) = (w, h);
            }
            "--quit-after" => {
                let v = val("--quit-after")?;
                o.quit_after = Some(v.parse().map_err(|_| format!("--quit-after wants seconds, got {v}"))?);
            }
            "--jpg" => o.jpg = true,
            "--fullscreen" => o.fullscreen = true,
            "--pip" => o.pip = true,
            "--stats" => o.stats = true,
            "--check-login-store" => o.check_login_store = true,
            "-h" | "--help" => o.help = true,
            // macOS hands a bundle launched from Finder a process serial number
            s if s.starts_with("-psn_") => {}
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Options, String> {
        parse(s.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_flags() {
        let o = p("--section live --play dr1 --size 1600x900 --stats --quit-after 60 --jpg --open /serier/x").unwrap();
        assert_eq!(o.section, Section::Live);
        assert_eq!(o.play.as_deref(), Some("dr1"));
        assert_eq!(o.open.as_deref(), Some("/serier/x"));
        assert_eq!((o.width, o.height), (1600.0, 900.0));
        assert!(o.stats && o.jpg && !o.no_login_gate);
        assert_eq!(o.quit_after, Some(60));
        assert_eq!(p("").unwrap(), Options::default());
        let f = p("--play dr1 --fullscreen --pip").unwrap();
        assert!(f.fullscreen && f.pip);
        assert!(p("--check-login-store").unwrap().check_login_store);
        let m = p("--play-path /episode/y -psn_0_12345").unwrap();
        assert!(m.no_login_gate && m.play_path.as_deref() == Some("/episode/y"));
    }

    #[test]
    fn rejects_bad_input() {
        assert!(p("--section nowhere").is_err());
        assert!(p("--size big").is_err());
        assert!(p("--play").is_err());
        assert!(p("--frobnicate").is_err());
    }
}
