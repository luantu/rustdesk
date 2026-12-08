import 'package:flutter/foundation.dart';
import 'native_model.dart' if (dart.library.html) 'web_model.dart';
import 'package:flutter_hbb/generated_bridge.dart'
    if (dart.library.html) 'package:flutter_hbb/web/bridge.dart';

final platformFFI = PlatformFFI.instance;
final localeName = PlatformFFI.localeName;

RustdeskImpl get bind => platformFFI.ffiBind;

/// Returns true for a saved change, false for a no-op, and null on save failure.
Future<bool?> updatePeerFavorites(Iterable<String> ids, bool favorite) async {
  if (!kIsWeb && defaultTargetPlatform == TargetPlatform.macOS) {
    final result = await compute(
        (List<String> targets) => PlatformFFI.setMacFavorites(targets, favorite),
        ids.toList());
    return result < 0 ? null : result == 1;
  }

  final favorites = (await bind.mainGetFav()).toList();
  var changed = false;
  for (final id in ids) {
    if (favorite) {
      if (!favorites.contains(id)) {
        favorites.add(id);
        changed = true;
      }
    } else if (favorites.remove(id)) {
      changed = true;
    }
  }
  if (changed) await bind.mainStoreFav(favs: favorites);
  return changed;
}

String ffiGetByName(String name, [String arg = '']) {
  return PlatformFFI.getByName(name, arg);
}

void ffiSetByName(String name, [String value = '']) {
  PlatformFFI.setByName(name, value);
}
