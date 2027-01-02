//! Zero-dependency native Linux MPRIS2 integration over `gtk4::gio::DBusConnection`.
//! Powers GNOME/KDE/Waybar media widgets, `playerctl`, Bluetooth headsets, and global media keys
//! on both Wayland and X11 with ZERO extra crates.

use crate::vk_api::Track;
use gtk4::gio::{
    self, BusNameOwnerFlags, BusType, DBusConnection, DBusNodeInfo, RegistrationId,
};
use gtk4::glib::prelude::ToVariant;
use gtk4::glib::{self, Variant};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const MPRIS_PATH: &str = "/org/mpris/MediaPlayer2";
const MPRIS_BUS_NAME: &str = "org.mpris.MediaPlayer2.vktiny";

const MPRIS_XML: &str = r#"
<node>
  <interface name="org.mpris.MediaPlayer2">
    <method name="Raise"/>
    <method name="Quit"/>
    <property name="CanQuit" type="b" access="read"/>
    <property name="CanRaise" type="b" access="read"/>
    <property name="HasTrackList" type="b" access="read"/>
    <property name="Identity" type="s" access="read"/>
    <property name="DesktopEntry" type="s" access="read"/>
    <property name="SupportedUriSchemes" type="as" access="read"/>
    <property name="SupportedMimeTypes" type="as" access="read"/>
  </interface>
  <interface name="org.mpris.MediaPlayer2.Player">
    <method name="Next"/>
    <method name="Previous"/>
    <method name="Pause"/>
    <method name="PlayPause"/>
    <method name="Stop"/>
    <method name="Play"/>
    <method name="Seek">
      <arg name="Offset" type="x" direction="in"/>
    </method>
    <property name="PlaybackStatus" type="s" access="read"/>
    <property name="LoopStatus" type="s" access="read"/>
    <property name="Rate" type="d" access="read"/>
    <property name="Shuffle" type="b" access="read"/>
    <property name="Metadata" type="a{sv}" access="read"/>
    <property name="Volume" type="d" access="readwrite"/>
    <property name="Position" type="x" access="read"/>
    <property name="MinimumRate" type="d" access="read"/>
    <property name="MaximumRate" type="d" access="read"/>
    <property name="CanGoNext" type="b" access="read"/>
    <property name="CanGoPrevious" type="b" access="read"/>
    <property name="CanPlay" type="b" access="read"/>
    <property name="CanPause" type="b" access="read"/>
    <property name="CanSeek" type="b" access="read"/>
    <property name="CanControl" type="b" access="read"/>
  </interface>
</node>
"#;

#[derive(Clone, Debug)]
pub enum MprisCommand {
    Play,
    Pause,
    PlayPause,
    Stop,
    Next,
    Previous,
    SeekRelativeUs(i64),
    SetVolume(f64),
    Raise,
    Quit,
}

#[derive(Default)]
struct MprisSnapshot {
    status: &'static str,
    title: String,
    artist: String,
    art_url: Option<String>,
    track_id: String,
    length_us: i64,
    position_us: i64,
    volume: f64,
    shuffle: bool,
    repeat_mode: crate::config::RepeatMode,
}

pub struct MprisController {
    conn: Option<DBusConnection>,
    snap: Rc<RefCell<MprisSnapshot>>,
    _reg_root: Option<RegistrationId>,
    _reg_player: Option<RegistrationId>,
    _owner_id: Option<gio::OwnerId>,
    last_meta_key: (i64, i64),
    last_status: &'static str,
    last_shuffle: bool,
    last_repeat: crate::config::RepeatMode,
    last_volume: f64,
}

impl Drop for MprisController {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            if let Some(id) = self._reg_root.take() {
                let _ = conn.unregister_object(id);
            }
            if let Some(id) = self._reg_player.take() {
                let _ = conn.unregister_object(id);
            }
        }
        if let Some(oid) = self._owner_id.take() {
            gio::bus_unown_name(oid);
        }
    }
}

impl MprisController {
    pub fn install(on_cmd: impl Fn(MprisCommand) + 'static) -> Self {
        let snap = Rc::new(RefCell::new(MprisSnapshot {
            status: "Stopped",
            volume: 0.8,
            ..Default::default()
        }));
        let cb: Rc<dyn Fn(MprisCommand)> = Rc::new(on_cmd);
        let Ok(node_info) = DBusNodeInfo::for_xml(MPRIS_XML) else {
            return Self::empty(snap);
        };
        let (Some(root_iface), Some(player_iface)) = (
            node_info.lookup_interface("org.mpris.MediaPlayer2"),
            node_info.lookup_interface("org.mpris.MediaPlayer2.Player"),
        ) else {
            return Self::empty(snap);
        };

        let Ok(conn) = gio::bus_get_sync(BusType::Session, gio::Cancellable::NONE) else {
            return Self::empty(snap);
        };

        let owner_id = gio::bus_own_name_on_connection(
            &conn,
            MPRIS_BUS_NAME,
            BusNameOwnerFlags::NONE,
            |_, _| {},
            |_, _| {},
        );

        let cb_root = cb.clone();
        let reg_root = conn
            .register_object(MPRIS_PATH, &root_iface)
            .method_call(move |_, _, _, _, method, _, inv| {
                match method {
                    "Raise" => cb_root(MprisCommand::Raise),
                    "Quit" => cb_root(MprisCommand::Quit),
                    _ => {}
                }
                inv.return_value(None);
            })
            .property(move |_, _, _, _, prop| -> Variant {
                match prop {
                    "CanQuit" | "CanRaise" => true.to_variant(),
                    "HasTrackList" => false.to_variant(),
                    "Identity" => "VK Tiny".to_variant(),
                    "DesktopEntry" => "vktiny".to_variant(),
                    "SupportedUriSchemes" | "SupportedMimeTypes" => {
                        let empty: Vec<&str> = Vec::new();
                        empty.to_variant()
                    }
                    _ => "".to_variant(),
                }
            })
            .build()
            .ok();

        let snap_p = snap.clone();
        let snap_s = snap.clone();
        let cb_p = cb.clone();
        let cb_s = cb;
        let reg_player = conn
            .register_object(MPRIS_PATH, &player_iface)
            .method_call(move |_, _, _, _, method, params, inv| {
                match method {
                    "Next" => cb_p(MprisCommand::Next),
                    "Previous" => cb_p(MprisCommand::Previous),
                    "Pause" => cb_p(MprisCommand::Pause),
                    "PlayPause" => cb_p(MprisCommand::PlayPause),
                    "Stop" => cb_p(MprisCommand::Stop),
                    "Play" => cb_p(MprisCommand::Play),
                    "Seek" => {
                        if let Some(off) = params.child_value(0).get::<i64>() {
                            cb_p(MprisCommand::SeekRelativeUs(off));
                        }
                    }
                    _ => {}
                }
                inv.return_value(None);
            })
            .property(move |_, _, _, _, prop| -> Variant {
                let s = snap_p.borrow();
                match prop {
                    "PlaybackStatus" => s.status.to_variant(),
                    "LoopStatus" => s.repeat_mode.mpris_loop_status().to_variant(),
                    "Rate" | "MinimumRate" | "MaximumRate" => 1.0f64.to_variant(),
                    "Shuffle" => s.shuffle.to_variant(),
                    "Volume" => s.volume.clamp(0.0, 1.0).to_variant(),
                    "Position" => s.position_us.max(0).to_variant(),
                    "CanGoNext" | "CanGoPrevious" | "CanPlay" | "CanPause" | "CanSeek"
                    | "CanControl" => true.to_variant(),
                    "Metadata" => build_metadata_variant(&s),
                    _ => "".to_variant(),
                }
            })
            .set_property(move |_, _, _, _, prop, val| {
                if prop == "Volume" {
                    if let Some(v) = val.get::<f64>() {
                        if !v.is_finite() {
                            return false;
                        }
                        let c = v.clamp(0.0, 1.0);
                        snap_s.borrow_mut().volume = c;
                        cb_s(MprisCommand::SetVolume(c));
                        return true;
                    }
                }
                false
            })
            .build()
            .ok();

        Self {
            conn: Some(conn),
            snap,
            _reg_root: reg_root,
            _reg_player: reg_player,
            _owner_id: Some(owner_id),
            last_meta_key: (0, 0),
            last_status: "Stopped",
            last_shuffle: false,
            last_repeat: crate::config::RepeatMode::Off,
            last_volume: 0.8,
        }
    }

    fn empty(snap: Rc<RefCell<MprisSnapshot>>) -> Self {
        Self {
            conn: None,
            snap,
            _reg_root: None,
            _reg_player: None,
            _owner_id: None,
            last_meta_key: (0, 0),
            last_status: "Stopped",
            last_shuffle: false,
            last_repeat: crate::config::RepeatMode::Off,
            last_volume: 0.8,
        }
    }

    pub fn set_position_us(&self, pos_ms: u64) {
        if let Ok(mut s) = self.snap.try_borrow_mut() {
            s.position_us = pos_ms.saturating_mul(1000).min(i64::MAX as u64) as i64;
        }
    }

    pub fn update(
        &mut self,
        track: Option<&Track>,
        active: bool,
        playing: bool,
        pos_ms: u64,
        dur_ms: u64,
        volume: f64,
        shuffle: bool,
        repeat_mode: crate::config::RepeatMode,
    ) {
        let status = if !active {
            "Stopped"
        } else if playing {
            "Playing"
        } else {
            "Paused"
        };
        let key = track.map_or((0, 0), |t| (t.owner_id, t.id));
        let vol_clean = if volume.is_finite() {
            volume.clamp(0.0, 1.0)
        } else {
            self.last_volume
        };
        let meta_changed = key != self.last_meta_key;
        let status_changed = status != self.last_status;
        let flags_changed = shuffle != self.last_shuffle || repeat_mode != self.last_repeat;
        let vol_changed = (vol_clean - self.last_volume).abs() > 0.005;

        {
            let mut s = self.snap.borrow_mut();
            s.status = status;
            s.volume = vol_clean;
            s.shuffle = shuffle;
            s.repeat_mode = repeat_mode;
            s.position_us = pos_ms.saturating_mul(1000).min(i64::MAX as u64) as i64;
            s.length_us = dur_ms.saturating_mul(1000).min(i64::MAX as u64) as i64;
            if meta_changed {
                if let Some(t) = track {
                    s.title = t.title.to_string();
                    s.artist = t.artist.to_string();
                    s.art_url = t.cover_url.as_ref().map(|u| u.to_string());
                    let oid_part = if t.owner_id < 0 {
                        format!("n{}", t.owner_id.unsigned_abs())
                    } else {
                        t.owner_id.to_string()
                    };
                    s.track_id = format!(
                        "/com/zxc5564/vktiny/track/{oid_part}_{}",
                        t.id.unsigned_abs()
                    );
                } else {
                    s.title.clear();
                    s.artist.clear();
                    s.art_url = None;
                    s.track_id.clear();
                }
            }
        }

        if !meta_changed && !status_changed && !flags_changed && !vol_changed {
            return;
        }
        self.last_meta_key = key;
        self.last_status = status;
        self.last_shuffle = shuffle;
        self.last_repeat = repeat_mode;
        self.last_volume = vol_clean;

        let Some(ref conn) = self.conn else {
            return;
        };
        let mut changed: HashMap<&str, Variant> = HashMap::new();
        {
            let s = self.snap.borrow();
            if status_changed {
                changed.insert("PlaybackStatus", status.to_variant());
            }
            if meta_changed {
                changed.insert("Metadata", build_metadata_variant(&s));
            }
            if flags_changed {
                changed.insert("Shuffle", shuffle.to_variant());
                changed.insert(
                    "LoopStatus",
                    repeat_mode.mpris_loop_status().to_variant(),
                );
            }
            if vol_changed {
                changed.insert("Volume", vol_clean.to_variant());
            }
        }
        let invalidated: Vec<&str> = Vec::new();
        let params = (
            "org.mpris.MediaPlayer2.Player",
            changed,
            invalidated,
        )
            .to_variant();
        let _ = conn.emit_signal(
            None,
            MPRIS_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            Some(&params),
        );
    }
}

fn build_metadata_variant(s: &MprisSnapshot) -> Variant {
    let mut map: HashMap<String, Variant> = HashMap::new();
    if !s.track_id.is_empty() {
        if let Ok(op) = glib::variant::ObjectPath::try_from(s.track_id.as_str()) {
            map.insert("mpris:trackid".to_string(), op.to_variant());
        }
    }
    if s.length_us > 0 {
        map.insert("mpris:length".to_string(), s.length_us.to_variant());
    }
    if !s.title.is_empty() {
        map.insert("xesam:title".to_string(), s.title.to_variant());
    }
    if !s.artist.is_empty() {
        map.insert("xesam:artist".to_string(), vec![s.artist.as_str()].to_variant());
    }
    if let Some(ref url) = s.art_url {
        map.insert("mpris:artUrl".to_string(), url.to_variant());
    }
    map.to_variant()
}
