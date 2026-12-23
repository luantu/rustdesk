import 'package:flutter/material.dart';

enum WindowsCaption { menu, minimize, maximize, restore, close, add }

// The caption must remain usable even if Windows cannot resolve the Tabbar font.
class WindowsCaptionPainter extends CustomPainter {
  const WindowsCaptionPainter(this.glyph, this.color);

  final WindowsCaption glyph;
  final Color color;

  @override
  void paint(Canvas canvas, Size size) {
    final pen = Paint()
      ..color = color
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1;
    canvas.save();
    canvas.scale(size.width / 12, size.height / 12);
    switch (glyph) {
      case WindowsCaption.menu:
        for (final y in const [2.5, 5.5, 8.5]) {
          canvas.drawLine(Offset(1, y), Offset(11, y), pen);
        }
        break;
      case WindowsCaption.minimize:
        canvas.drawLine(const Offset(1, 6.5), const Offset(11, 6.5), pen);
        break;
      case WindowsCaption.maximize:
        canvas.drawRect(const Rect.fromLTRB(1.5, 1.5, 10.5, 10.5), pen);
        break;
      case WindowsCaption.restore:
        canvas.drawRect(const Rect.fromLTRB(1.5, 3.5, 8.5, 10.5), pen);
        canvas.drawPath(
          Path()
            ..moveTo(3.5, 3.5)
            ..lineTo(3.5, 1.5)
            ..lineTo(10.5, 1.5)
            ..lineTo(10.5, 8.5)
            ..lineTo(8.5, 8.5),
          pen,
        );
        break;
      case WindowsCaption.close:
        canvas.drawLine(const Offset(1.5, 1.5), const Offset(10.5, 10.5), pen);
        canvas.drawLine(const Offset(10.5, 1.5), const Offset(1.5, 10.5), pen);
        break;
      case WindowsCaption.add:
        canvas.drawLine(const Offset(1, 5.5), const Offset(10, 5.5), pen);
        canvas.drawLine(const Offset(5.5, 1), const Offset(5.5, 10), pen);
        break;
    }
    canvas.restore();
  }

  @override
  bool shouldRepaint(WindowsCaptionPainter oldDelegate) =>
      glyph != oldDelegate.glyph || color != oldDelegate.color;
}
