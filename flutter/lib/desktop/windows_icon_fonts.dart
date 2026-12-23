import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';

// Each desktop window has its own engine. Register the bundled bytes under
// Flutter's aliases before the first layout, even when the engine skipped
// asset fonts. The six TTFs all have the same internal name ("iconfont").
Future<void> loadWindowsIconFonts() async {
  const assets = {
    'MaterialIcons': 'fonts/MaterialIcons-Regular.otf',
    'Tabbar': 'assets/tabbar.ttf',
    'PeerSearchbar': 'assets/peer_searchbar.ttf',
    'AddressBook': 'assets/address_book.ttf',
    'DeviceGroup': 'assets/device_group.ttf',
    'More': 'assets/more.ttf',
    'GestureIcons': 'assets/gestures.ttf',
  };
  await Future.wait(assets.entries.map((entry) async {
    try {
      final loader = FontLoader(entry.key)..addFont(rootBundle.load(entry.value));
      await loader.load();
    } catch (error) {
      debugPrint('Failed to load Windows icon font ${entry.key}: $error');
    }
  }));
}
