import Cocoa
import FlutterMacOS

@main
class AppDelegate: FlutterAppDelegate {
    var launched = false;
  override func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
      dummy_method_to_enforce_bundling()
    // https://github.com/leanflutter/window_manager/issues/214
    return false
  }
    
    override func applicationShouldOpenUntitledFile(_ sender: NSApplication) -> Bool {
        if (launched) {
            handle_applicationShouldOpenUntitledFile();
        }
        return true
    }
    
    override func applicationDidFinishLaunching(_ aNotification: Notification) {
        launched = true;
        if ProcessInfo.processInfo.environment["RUSTDESK_MENU_BAR_STARTUP"] != "1" {
            NSApplication.shared.activate(ignoringOtherApps: true)
        } else if NSApp.keyWindow == nil {
            NSApp.setActivationPolicy(.accessory)
            NotificationCenter.default.addObserver(
                self, selector: #selector(restoreRegularActivation(_:)),
                name: NSWindow.didBecomeKeyNotification, object: nil)
        }
    }

    @objc private func restoreRegularActivation(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NotificationCenter.default.removeObserver(self, name: NSWindow.didBecomeKeyNotification, object: nil)
    }
}
