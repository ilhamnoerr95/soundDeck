//! Menu bar UI. The menu is rebuilt every time it opens, from the current Core Audio state.

use std::cell::{OnceCell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationDelegate, NSEvent,
    NSAccessibility,
    NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuDelegate, NSMenuItem, NSSlider,
    NSTextField, NSView, NSWorkspace,
};
use objc2_core_audio::AudioObjectID;
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString, NSURL};
use objc2_app_kit::NSRunningApplication;

use crate::audio::{self, Route};

struct App {
    name: String,
    processes: Vec<AudioObjectID>,
    volume: f32,
    muted: bool,
    /// 0 follows the system default output.
    device: AudioObjectID,
    route: Option<(Route, AudioObjectID)>,
    error: Option<String>,
}

impl App {
    fn gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    /// Routes the app through a tap only while it differs from normal playback.
    fn apply(&mut self, rebuild: bool) {
        if !self.muted && self.volume >= 1.0 && self.device == 0 {
            self.route = None;
            return;
        }
        let target = if self.device == 0 { audio::default_output() } else { self.device };
        if let Some((route, routed_to)) = &self.route {
            if !rebuild && *routed_to == target {
                route.set_gain(self.gain());
                return;
            }
        }
        self.route = None;
        match Route::new(&self.processes, target, self.gain()) {
            Ok(route) => {
                self.route = Some((route, target));
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
    }
}

pub struct Ivars {
    apps: RefCell<Vec<App>>,
    menu: OnceCell<Retained<NSMenu>>,
}

fn pack(app: usize, value: u32) -> isize {
    ((app as isize) << 32) | value as isize
}

fn unpack(tag: isize) -> (usize, u32) {
    ((tag >> 32) as usize, tag as u32)
}

fn app_name(pid: i32, bundle_id: &str) -> String {
    let name = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .and_then(|app| app.localizedName())
        .map(|n| n.to_string())
        .unwrap_or_else(|| if bundle_id.is_empty() { format!("PID {pid}") } else { bundle_id.to_string() });
    // Group browser helpers ("Google Chrome Helper (Renderer)") under their app.
    name.split(" Helper").next().unwrap_or(&name).to_string()
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Ivars]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    // Opening the app again (Spotlight, Finder) shows the menu at the cursor, for when the
    // menu bar icon is hidden behind the notch.
    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn should_handle_reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            self.show_menu();
            false
        }
    }

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.refresh();
            self.build(menu);
        }
    }

    impl Controller {
        #[unsafe(method(sliderMoved:))]
        fn slider_moved(&self, sender: &NSSlider) {
            let volume = sender.doubleValue() as f32;
            if let Some(label) = unsafe { sender.superview() }.and_then(|v| v.subviews().lastObject()) {
                if let Ok(label) = label.downcast::<NSTextField>() {
                    label.setStringValue(&NSString::from_str(&percent(volume)));
                }
            }
            self.update(sender.tag() as usize, |app| app.volume = volume);
        }

        #[unsafe(method(setVolume:))]
        fn set_volume(&self, sender: &NSMenuItem) {
            let (i, pct) = unpack(sender.tag());
            self.update(i, |app| app.volume = pct as f32 / 100.0);
        }

        #[unsafe(method(toggleMute:))]
        fn toggle_mute(&self, sender: &NSMenuItem) {
            self.update(sender.tag() as usize, |app| app.muted = !app.muted);
        }

        #[unsafe(method(pickAppOutput:))]
        fn pick_app_output(&self, sender: &NSMenuItem) {
            let (i, device) = unpack(sender.tag());
            self.update(i, |app| app.device = device);
        }

        #[unsafe(method(pickSystemOutput:))]
        fn pick_system_output(&self, sender: &NSMenuItem) {
            audio::set_default_output(sender.tag() as AudioObjectID);
        }

        #[unsafe(method(openPrivacySettings:))]
        fn open_privacy_settings(&self, _sender: &NSMenuItem) {
            let url = "x-apple.systempreferences:com.apple.preference.security?Privacy_AudioCapture";
            if let Some(url) = NSURL::URLWithString(&NSString::from_str(url)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }
    }
);

impl Controller {
    pub fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { apps: RefCell::new(Vec::new()), menu: OnceCell::new() });
        unsafe { msg_send![super(this), init] }
    }

    pub fn attach(&self, menu: Retained<NSMenu>) {
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        NSApplication::sharedApplication(self.mtm()).setDelegate(Some(ProtocolObject::from_ref(self)));
        let _ = self.ivars().menu.set(menu);
    }

    pub fn show_menu(&self) {
        if let Some(menu) = self.ivars().menu.get() {
            NSApplication::sharedApplication(self.mtm()).activate();
            menu.popUpMenuPositioningItem_atLocation_inView(None, NSEvent::mouseLocation(), None);
        }
    }

    fn update(&self, i: usize, change: impl FnOnce(&mut App)) {
        let mut apps = self.ivars().apps.borrow_mut();
        if let Some(app) = apps.get_mut(i) {
            let device_before = app.device;
            change(app);
            let rebuild = app.device != device_before;
            app.apply(rebuild);
        }
    }

    /// Syncs the app list with what is playing. Apps we route stay listed while their processes live.
    fn refresh(&self) {
        let processes = audio::processes();
        let mut groups: Vec<(String, Vec<AudioObjectID>)> = Vec::new();
        for p in processes.iter().filter(|p| p.playing) {
            let name = app_name(p.pid, &p.bundle_id);
            match groups.iter_mut().find(|(n, _)| *n == name) {
                Some((_, ids)) => ids.push(p.id),
                None => groups.push((name, vec![p.id])),
            }
        }

        let mut apps = self.ivars().apps.borrow_mut();
        apps.retain(|app| app.route.is_some() && app.processes.iter().any(|id| processes.iter().any(|p| p.id == *id)));
        for (name, ids) in groups {
            match apps.iter_mut().find(|a| a.name == name) {
                Some(app) if app.processes != ids && !ids.iter().all(|id| app.processes.contains(id)) => {
                    app.processes = ids;
                    app.apply(true);
                }
                Some(_) => {}
                None => apps.push(App { name, processes: ids, volume: 1.0, muted: false, device: 0, route: None, error: None }),
            }
        }
        // Apps that follow the system default must move when the default changes.
        let default = audio::default_output();
        for app in apps.iter_mut().filter(|a| a.device == 0) {
            if matches!(app.route, Some((_, to)) if to != default) {
                app.apply(true);
            }
        }
        apps.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    }

    fn build(&self, menu: &NSMenu) {
        let mtm = self.mtm();
        menu.removeAllItems();
        let devices = audio::output_devices();
        let apps = self.ivars().apps.borrow();

        if apps.is_empty() {
            menu.addItem(&label_item("No apps are playing sound", mtm));
        }
        for (i, app) in apps.iter().enumerate() {
            let title = if app.muted { format!("{} (muted)", app.name) } else { app.name.clone() };
            let header = NSMenuItem::new(mtm);
            header.setTitle(&NSString::from_str(&title));
            header.setSubmenu(Some(&self.app_submenu(i, app, &devices)));
            menu.addItem(&header);
            menu.addItem(&self.slider_item(i, app));
            if let Some(err) = &app.error {
                menu.addItem(&label_item(&format!("Could not control {}: {err}", app.name), mtm));
                menu.addItem(&self.action_item("Allow Audio Recording in System Settings…", sel!(openPrivacySettings:), 0));
            }
        }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&label_item("System output", mtm));
        let default = audio::default_output();
        for d in &devices {
            let item = self.action_item(&d.name, sel!(pickSystemOutput:), d.id as isize);
            item.setState(if d.id == default { NSControlStateValueOn } else { NSControlStateValueOff });
            menu.addItem(&item);
        }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&label_item("Created by ilhamnrachman", mtm));
        let quit = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(
                NSMenuItem::alloc(mtm),
                &NSString::from_str("Quit SoundDeck"),
                Some(sel!(terminate:)),
                &NSString::from_str("q"),
            )
        };
        menu.addItem(&quit);
    }

    fn app_submenu(&self, i: usize, app: &App, devices: &[audio::Device]) -> Retained<NSMenu> {
        let mtm = self.mtm();
        let menu = NSMenu::new(mtm);
        let mute = self.action_item("Mute", sel!(toggleMute:), i as isize);
        mute.setState(if app.muted { NSControlStateValueOn } else { NSControlStateValueOff });
        menu.addItem(&mute);

        // Keyboard path for volume, since sliders inside a menu cannot take focus.
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&label_item("Volume", mtm));
        for pct in [0u32, 25, 50, 75, 100] {
            let item = self.action_item(&format!("{pct}%"), sel!(setVolume:), pack(i, pct));
            let current = (app.volume * 100.0).round() as u32 == pct;
            item.setState(if current { NSControlStateValueOn } else { NSControlStateValueOff });
            menu.addItem(&item);
        }

        menu.addItem(&NSMenuItem::separatorItem(mtm));
        menu.addItem(&label_item("Output", mtm));
        let follow = self.action_item("Same as system", sel!(pickAppOutput:), pack(i, 0));
        follow.setState(if app.device == 0 { NSControlStateValueOn } else { NSControlStateValueOff });
        menu.addItem(&follow);
        for d in devices {
            let item = self.action_item(&d.name, sel!(pickAppOutput:), pack(i, d.id));
            item.setState(if app.device == d.id { NSControlStateValueOn } else { NSControlStateValueOff });
            menu.addItem(&item);
        }
        menu
    }

    fn slider_item(&self, i: usize, app: &App) -> Retained<NSMenuItem> {
        let mtm = self.mtm();
        let view = NSView::initWithFrame(NSView::alloc(mtm), rect(0.0, 0.0, 260.0, 26.0));
        let slider = unsafe {
            NSSlider::sliderWithValue_minValue_maxValue_target_action(
                app.volume as f64,
                0.0,
                1.0,
                Some(self as &AnyObject),
                Some(sel!(sliderMoved:)),
                mtm,
            )
        };
        slider.setFrame(rect(20.0, 3.0, 184.0, 20.0));
        slider.setTag(i as isize);
        slider.setContinuous(true);
        slider.setEnabled(!app.muted);
        slider.setAccessibilityLabel(Some(&NSString::from_str(&format!("{} volume", app.name))));
        let value = NSTextField::labelWithString(&NSString::from_str(&percent(app.volume)), mtm);
        value.setFrame(rect(210.0, 5.0, 44.0, 16.0));
        view.addSubview(&slider);
        view.addSubview(&value);

        let item = NSMenuItem::new(mtm);
        item.setView(Some(&view));
        item
    }

    fn action_item(&self, title: &str, action: Sel, tag: isize) -> Retained<NSMenuItem> {
        let item = NSMenuItem::new(self.mtm());
        item.setTitle(&NSString::from_str(title));
        unsafe {
            item.setTarget(Some(self as &AnyObject));
            item.setAction(Some(action));
        }
        item.setTag(tag);
        item
    }
}

fn label_item(title: &str, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    let item = NSMenuItem::new(mtm);
    item.setTitle(&NSString::from_str(title));
    item.setEnabled(false);
    item
}

fn percent(volume: f32) -> String {
    format!("{}%", (volume * 100.0).round() as u32)
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

#[cfg(test)]
mod tests {
    use super::{pack, unpack};

    #[test]
    fn tag_roundtrip() {
        assert_eq!(unpack(pack(3, 0)), (3, 0));
        assert_eq!(unpack(pack(7, u32::MAX)), (7, u32::MAX));
    }
}
