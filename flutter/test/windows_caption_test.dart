import 'dart:ui';

import 'package:flutter_hbb/desktop/widgets/windows_caption.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test(
    'Windows caption controls render distinct symbols without fonts',
    () async {
      final masks = <String>{};
      for (final glyph in WindowsCaption.values) {
        final recorder = PictureRecorder();
        WindowsCaptionPainter(
          glyph,
          const Color(0xffffffff),
        ).paint(Canvas(recorder), const Size.square(12));
        final picture = recorder.endRecording();
        final image = await picture.toImage(12, 12);
        final pixels = (await image.toByteData())!;
        final mask = List.generate(
          144,
          (i) => pixels.getUint8(i * 4 + 3) > 100 ? '#' : '.',
        ).join();
        expect(mask, contains('#'), reason: glyph.name);
        expect(masks.add(mask), isTrue, reason: glyph.name);
        image.dispose();
        picture.dispose();
      }
    },
  );
}
