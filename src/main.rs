mod audio;
mod menu;

use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy, NSImage, NSMenu, NSStatusBar, NSVariableStatusItemLength};
use objc2_foundation::{NSString, NSUserDefaults};

fn main() {
    let mtm = MainThreadMarker::new().expect("must start on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);

    let controller = menu::Controller::new(mtm);
    let menu = NSMenu::new(mtm);

    // New status items land at the far left, behind the notch on MacBooks. Start next to the
    // Control Center icons instead; a later Cmd-drag by the user overwrites this.
    let key = NSString::from_str("NSStatusItem Preferred Position SoundDeck");
    let defaults = NSUserDefaults::standardUserDefaults();
    if defaults.objectForKey(&key).is_none() {
        defaults.setDouble_forKey(260.0, &key);
    }

    let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
    item.setAutosaveName(Some(&NSString::from_str("SoundDeck")));
    if let Some(button) = item.button(mtm) {
        if let Some(icon) = NSImage::imageNamed(&NSString::from_str("menu-icon")) {
            icon.setTemplate(true);
            button.setImage(Some(&icon));
        } else {
            button.setTitle(&NSString::from_str("SoundDeck"));
        }
        button.setToolTip(Some(&NSString::from_str("SoundDeck")));
    }
    item.setMenu(Some(&menu));
    controller.attach(menu);

    app.run();
}
