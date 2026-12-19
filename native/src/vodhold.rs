//! The TV's side of the vod hold (the model is `kanal_core::vodhold`): every command to the media server passes
//! `note_cmd`, and a load or a stop ends the hold.

pub use kanal_core::vodhold::*;
use crate::media::Cmd;

/// Every command to the media server passes here: a load or a stop ends the hold
pub fn note_cmd(cmd: &Cmd) {
    if matches!(cmd, Cmd::Play { .. } | Cmd::PlayVod { .. } | Cmd::PlayClip { .. } | Cmd::Stop) {
        global().let_go();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_load_or_a_stop_ends_it_but_a_pause_or_seek_does_not() {
        global().leave("1", 5000, true, false, false, 0);
        note_cmd(&Cmd::Pause);
        note_cmd(&Cmd::Seek(10));
        assert!(global().is_held());
        note_cmd(&Cmd::Play { master: "x".into(), max_height: 720, adaptive: false });
        assert!(!global().is_held());
        global().leave("1", 5000, true, false, false, 0);
        note_cmd(&Cmd::Stop);
        assert!(!global().is_held());
    }
}
