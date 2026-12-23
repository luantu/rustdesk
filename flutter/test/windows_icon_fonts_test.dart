import 'dart:ui' as ui;

import 'package:flutter/material.dart';
import 'package:flutter_hbb/desktop/windows_icon_fonts.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  test('Windows settings and device icons render distinct glyphs', () async {
    await loadWindowsIconFonts();
    final masks = <String>{};
    for (final icon in const [
      Icons.build_sharp,
      Icons.settings,
      Icons.enhanced_encryption_outlined,
      Icons.link_outlined,
      Icons.desktop_windows_outlined,
      Icons.person_outline,
      Icons.print_outlined,
      Icons.info_outline,
      IconData(0xe628, fontFamily: 'Tabbar'),
      IconData(0xe6a4, fontFamily: 'PeerSearchbar'),
      IconData(0xe602, fontFamily: 'AddressBook'),
      IconData(0xe748, fontFamily: 'DeviceGroup'),
      IconData(0xe609, fontFamily: 'More'),
      IconData(0xe65c, fontFamily: 'GestureIcons'),
    ]) {
      final recorder = ui.PictureRecorder();
      final painter = TextPainter(
        text: TextSpan(
          text: String.fromCharCode(icon.codePoint),
          style: TextStyle(fontFamily: icon.fontFamily, fontSize: 32, height: 1),
        ),
        textDirection: TextDirection.ltr,
      )..layout();
      painter.paint(Canvas(recorder), Offset.zero);
      painter.dispose();
      final picture = recorder.endRecording();
      final image = await picture.toImage(32, 32);
      final bytes = (await image.toByteData())!;
      final mask = List.generate(1024, (i) => bytes.getUint8(i * 4 + 3));
      expect(mask.any((alpha) => alpha > 100), isTrue, reason: '$icon');
      expect(masks.add(String.fromCharCodes(mask)), isTrue, reason: '$icon');
      image.dispose();
      picture.dispose();
    }
  });
}
