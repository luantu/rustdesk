import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:flutter_hbb/desktop/pages/windows_mac_shortcuts.dart';

void main() {
  testWidgets(
      'Windows remembers selected Mac shortcuts across disable and reopen',
      (tester) async {
    var saved = '';
    Future<void> open() => tester.pumpWidget(MaterialApp(
          home: Scaffold(
              body: SizedBox(
                  width: 510,
                  child: WindowsMacShortcuts(
                    key: UniqueKey(),
                    value: saved,
                    resetLabel: 'Reset',
                    onChanged: (v) => saved = v,
                  ))),
        ));
    await open();
    expect(find.text('12 / 12'), findsOneWidget);
    await tester.tap(find.text('⌘ C   →   Ctrl + C'));
    await tester.pumpAndSettle();
    expect(saved, '+XVAZFSNOPTW');
    await tester.tap(find.byType(Switch));
    await tester.pumpAndSettle();
    expect(saved, '-XVAZFSNOPTW');
    await open();
    expect(find.byType(Checkbox), findsNothing);
    await tester.tap(find.byType(Switch));
    await tester.pumpAndSettle();
    expect(tester.widget<Checkbox>(find.byType(Checkbox).first).value, isFalse);
    await tester.tap(find.text('Reset'));
    await tester.pumpAndSettle();
    expect(saved, '+CXVAZFSNOPTW');
  });
}
