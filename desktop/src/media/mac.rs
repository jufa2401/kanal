//! macOS: MPRemoteCommandCenter (media keys, AirPods, Control Center) and MPNowPlayingInfoCenter.

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::NSImage;
use objc2_foundation::{NSArray, NSData, NSMutableDictionary, NSNumber, NSSize, NSString};
use objc2_media_player::{
    MPMediaItemArtwork, MPMediaItemPropertyArtist, MPMediaItemPropertyArtwork, MPMediaItemPropertyPlaybackDuration,
    MPMediaItemPropertyTitle, MPNowPlayingInfoCenter, MPNowPlayingInfoMediaType, MPNowPlayingInfoPropertyDefaultPlaybackRate,
    MPNowPlayingInfoPropertyElapsedPlaybackTime, MPNowPlayingInfoPropertyIsLiveStream, MPNowPlayingInfoPropertyMediaType,
    MPNowPlayingInfoPropertyPlaybackRate, MPNowPlayingPlaybackState, MPRemoteCommand, MPRemoteCommandCenter,
    MPRemoteCommandEvent, MPRemoteCommandHandlerStatus, MPSkipIntervalCommandEvent,
};

use super::{NowPlaying, Remote, SKIP_S};

/// The artwork made from a picture: its address and length, and the artwork
type Artwork = ((usize, usize), Retained<MPMediaItemArtwork>);

pub struct MacMedia {
    commands: Retained<MPRemoteCommandCenter>,
    /// The handlers' targets (kept: removing them would end the commands)
    _targets: Vec<Retained<AnyObject>>,
    /// The artwork made from the last picture's bytes (address and length), reused while it is the same
    artwork: RefCell<Option<Artwork>>,
}

/// The skip command's interval from its event (the preferred interval when the event has none)
fn skip_interval(ev: NonNull<MPRemoteCommandEvent>) -> f64 {
    // SAFETY: the skip commands send MPSkipIntervalCommandEvent, a subclass of the event type
    let ev = unsafe { ev.cast::<MPSkipIntervalCommandEvent>().as_ref() };
    // SAFETY: a getter on the event, which MediaPlayer keeps alive while the handler runs
    let s = unsafe { ev.interval() };
    if s > 0.0 { s } else { SKIP_S }
}

impl MacMedia {
    pub fn new() -> Option<MacMedia> {
        MainThreadMarker::new()?;
        // SAFETY: a class method without arguments, on the main thread (checked above)
        let commands = unsafe { MPRemoteCommandCenter::sharedCommandCenter() };
        let mut targets = Vec::new();
        let mut add = |cmd: &MPRemoteCommand, f: fn(NonNull<MPRemoteCommandEvent>) -> Remote| {
            let block = RcBlock::new(move |ev: NonNull<MPRemoteCommandEvent>| {
                let r = f(ev);
                eprintln!("kanal: remote command {r:?} (MPRemoteCommandCenter)");
                super::push(r);
                MPRemoteCommandHandlerStatus::Success
            });
            // SAFETY: the block has the handler's signature and owns what it uses (a fn pointer); the command copies it
            targets.push(unsafe { cmd.addTargetWithHandler(&block) });
        };
        // SAFETY: getters and setters of the shared center's own commands, on the main thread; the intervals are an array of
        // NSNumber, as the property wants. Only the two skip commands get `skip_interval`, which needs their event
        unsafe {
            add(&commands.playCommand(), |_| Remote::Play);
            add(&commands.pauseCommand(), |_| Remote::Pause);
            add(&commands.togglePlayPauseCommand(), |_| Remote::Toggle);
            add(&commands.nextTrackCommand(), |_| Remote::NextTrack);
            add(&commands.previousTrackCommand(), |_| Remote::PreviousTrack);
            let fwd = commands.skipForwardCommand();
            let back = commands.skipBackwardCommand();
            let interval = NSNumber::new_f64(SKIP_S);
            let intervals = NSArray::from_slice(&[&*interval]);
            fwd.setPreferredIntervals(&intervals);
            back.setPreferredIntervals(&intervals);
            add(&fwd, |ev| Remote::SkipForward(skip_interval(ev)));
            add(&back, |ev| Remote::SkipBackward(skip_interval(ev)));
        }
        let m = MacMedia { commands, _targets: targets, artwork: RefCell::new(None) };
        m.enable(false, false, false, false);
        Some(m)
    }

    fn enable(&self, on: bool, skip: bool, next: bool, prev: bool) {
        let c = &self.commands;
        // SAFETY: plain setters on the commands of the center we retain
        unsafe {
            c.playCommand().setEnabled(on);
            c.pauseCommand().setEnabled(on);
            c.togglePlayPauseCommand().setEnabled(on);
            c.skipForwardCommand().setEnabled(on && skip);
            c.skipBackwardCommand().setEnabled(on && skip);
            c.nextTrackCommand().setEnabled(on && next);
            c.previousTrackCommand().setEnabled(on && prev);
        }
    }

    fn artwork_for(&self, bytes: &[u8]) -> Option<Retained<MPMediaItemArtwork>> {
        let key = (bytes.as_ptr() as usize, bytes.len());
        if let Some((k, a)) = &*self.artwork.borrow()
            && *k == key
        {
            return Some(a.clone());
        }
        let image = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(bytes))?;
        let size = image.size();
        let block = RcBlock::new(move |_size: NSSize| NonNull::from(&*image));
        // SAFETY: the block returns a valid NSImage: it owns `image`, and the artwork keeps the block
        let art = unsafe { MPMediaItemArtwork::initWithBoundsSize_requestHandler(MPMediaItemArtwork::alloc(), size, &block) };
        *self.artwork.borrow_mut() = Some((key, art.clone()));
        Some(art)
    }

    pub fn set(&self, np: &NowPlaying, artwork: Option<&[u8]>) {
        let info: Retained<NSMutableDictionary<NSString, AnyObject>> = NSMutableDictionary::new();
        let text = |k: &NSString, v: &str| info.insert(k, AsRef::<AnyObject>::as_ref(&*NSString::from_str(v)));
        let number = |k: &NSString, v: Retained<NSNumber>| info.insert(k, AsRef::<AnyObject>::as_ref(&*v));
        // SAFETY: the keys are MediaPlayer's own constants, each with the value type it documents (NSString, NSNumber,
        // MPMediaItemArtwork); the center copies the dictionary
        unsafe {
            text(MPMediaItemPropertyTitle, &np.title);
            if !np.programme.is_empty() {
                text(MPMediaItemPropertyArtist, &np.programme);
            }
            number(MPNowPlayingInfoPropertyMediaType, NSNumber::new_usize(MPNowPlayingInfoMediaType::Video.0));
            number(MPNowPlayingInfoPropertyIsLiveStream, NSNumber::new_bool(np.live));
            number(MPNowPlayingInfoPropertyPlaybackRate, NSNumber::new_f64(if np.playing { 1.0 } else { 0.0 }));
            number(MPNowPlayingInfoPropertyDefaultPlaybackRate, NSNumber::new_f64(1.0));
            if !np.live {
                number(MPNowPlayingInfoPropertyElapsedPlaybackTime, NSNumber::new_f64(np.elapsed.max(0.0)));
            }
            if let Some(d) = np.duration {
                number(MPMediaItemPropertyPlaybackDuration, NSNumber::new_f64(d));
            }
            if let Some(art) = artwork.and_then(|b| self.artwork_for(b)) {
                info.insert(MPMediaItemPropertyArtwork, AsRef::<AnyObject>::as_ref(&*art));
            }
            let center = MPNowPlayingInfoCenter::defaultCenter();
            center.setNowPlayingInfo(Some(&info));
            center.setPlaybackState(if np.playing { MPNowPlayingPlaybackState::Playing } else { MPNowPlayingPlaybackState::Paused });
        }
        self.enable(true, np.can_skip, np.has_next, np.has_prev);
    }

    pub fn clear(&self) {
        // SAFETY: a nil dictionary is how the center is cleared
        unsafe {
            let center = MPNowPlayingInfoCenter::defaultCenter();
            center.setNowPlayingInfo(None);
            center.setPlaybackState(MPNowPlayingPlaybackState::Stopped);
        }
        *self.artwork.borrow_mut() = None;
        self.enable(false, false, false, false);
    }
}
