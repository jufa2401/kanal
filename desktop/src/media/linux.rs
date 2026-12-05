//! Linux: MPRIS (`org.mpris.MediaPlayer2.kanal` on the session bus) through `souvlaki` (zbus, no libdbus), so
//! GNOME's and KDE's media controls, the keyboard's media keys and `playerctl` reach the app, and the desktop's
//! media panel shows the title, the programme, DR's picture and the position.
//!
//! Checked on GNOME 51 (a Linux PC): the name registers, Metadata/PlaybackStatus follow the player, and Seek, Pause
//! and Play from `busctl --user call org.mpris.MediaPlayer2.kanal /org/mpris/MediaPlayer2
//! org.mpris.MediaPlayer2.Player Seek x 30000000` arrive as remote commands (`playerctl -p kanal …` the same).

use std::time::Duration;

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};

use super::{NowPlaying, Remote, SKIP_S};

/// The well-known name's last part
const DBUS_NAME: &str = "kanal";

/// What an MPRIS call asks for in the app's terms (None: nothing the app does: Raise, Quit, volume, open URI)
pub fn remote_for(ev: &MediaControlEvent) -> Option<Remote> {
    let secs = |d: &Duration| if d.is_zero() { SKIP_S } else { d.as_secs_f64() };
    Some(match ev {
        MediaControlEvent::Play => Remote::Play,
        MediaControlEvent::Pause | MediaControlEvent::Stop => Remote::Pause,
        MediaControlEvent::Toggle => Remote::Toggle,
        MediaControlEvent::Next => Remote::NextTrack,
        MediaControlEvent::Previous => Remote::PreviousTrack,
        MediaControlEvent::Seek(SeekDirection::Forward) => Remote::SkipForward(SKIP_S),
        MediaControlEvent::Seek(SeekDirection::Backward) => Remote::SkipBackward(SKIP_S),
        MediaControlEvent::SeekBy(SeekDirection::Forward, d) => Remote::SkipForward(secs(d)),
        MediaControlEvent::SeekBy(SeekDirection::Backward, d) => Remote::SkipBackward(secs(d)),
        _ => return None,
    })
}

pub struct LinuxMedia {
    controls: MediaControls,
}

impl LinuxMedia {
    /// None when there is no session bus (logged)
    pub fn new() -> Option<LinuxMedia> {
        let config = PlatformConfig { display_name: "Kanal", dbus_name: DBUS_NAME, hwnd: None };
        let mut controls = match MediaControls::new(config) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("kanal: no MPRIS media controls ({e:?})");
                return None;
            }
        };
        // Runs on souvlaki's D-Bus thread: queue it and wake the app's tick
        let attached = controls.attach(|ev| match remote_for(&ev) {
            Some(r) => {
                eprintln!("kanal: remote command {r:?} (MPRIS)");
                super::push(r);
            }
            None => eprintln!("kanal: MPRIS {ev:?} ignored"),
        });
        if let Err(e) = attached {
            eprintln!("kanal: no MPRIS media controls ({e:?})");
            return None;
        }
        Some(LinuxMedia { controls })
    }

    pub fn set(&mut self, np: &NowPlaying) {
        let metadata = MediaMetadata {
            title: Some(&np.title),
            artist: (!np.programme.is_empty()).then_some(np.programme.as_str()),
            album: None,
            // DR's picture as is: GNOME Shell and Plasma load http(s) art URLs themselves
            cover_url: (!np.artwork_url.is_empty()).then_some(np.artwork_url.as_str()),
            duration: np.duration.filter(|d| *d > 0.0).map(Duration::from_secs_f64),
        };
        let progress = (!np.live).then(|| MediaPosition(Duration::from_secs_f64(np.elapsed.max(0.0))));
        let playback = if np.playing { MediaPlayback::Playing { progress } } else { MediaPlayback::Paused { progress } };
        if let Err(e) = self.controls.set_metadata(metadata).and_then(|_| self.controls.set_playback(playback)) {
            eprintln!("kanal: MPRIS update failed ({e:?})");
        }
    }

    pub fn clear(&mut self) {
        let _ = self.controls.set_metadata(MediaMetadata::default());
        let _ = self.controls.set_playback(MediaPlayback::Stopped);
    }
}

#[cfg(test)]
mod tests {
    use super::{MediaControlEvent, Remote, SKIP_S, SeekDirection, remote_for};
    use std::time::Duration;

    #[test]
    fn mpris_calls_map_to_the_apps_commands() {
        assert_eq!(remote_for(&MediaControlEvent::Toggle), Some(Remote::Toggle));
        assert_eq!(remote_for(&MediaControlEvent::Stop), Some(Remote::Pause));
        assert_eq!(remote_for(&MediaControlEvent::Next), Some(Remote::NextTrack));
        assert_eq!(remote_for(&MediaControlEvent::Seek(SeekDirection::Backward)), Some(Remote::SkipBackward(SKIP_S)));
        assert_eq!(remote_for(&MediaControlEvent::SeekBy(SeekDirection::Forward, Duration::from_secs(30))), Some(Remote::SkipForward(30.0)));
        assert_eq!(remote_for(&MediaControlEvent::Raise), None);
    }
}
