import 'package:flutter/material.dart';

const macCommandOption = 'mac-command-shortcuts';
const _letters = 'CXVAZFSNOPTW';

class WindowsMacShortcuts extends StatefulWidget {
  const WindowsMacShortcuts({
    super.key,
    required this.value,
    required this.resetLabel,
    required this.onChanged,
  });

  final String value;
  final String resetLabel;
  final ValueChanged<String>? onChanged;

  @override
  State<WindowsMacShortcuts> createState() => _WindowsMacShortcutsState();
}

class _WindowsMacShortcutsState extends State<WindowsMacShortcuts> {
  late bool _enabled = widget.value.isEmpty || widget.value.startsWith('+');
  late final Set<String> _checked =
      (widget.value.isEmpty ? _letters : widget.value.substring(1))
          .split('')
          .where(_letters.contains)
          .toSet();

  void _update(VoidCallback change) {
    setState(change);
    final keys = _letters.split('').where(_checked.contains).join();
    widget.onChanged?.call((_enabled ? '+' : '-') + keys);
  }

  @override
  Widget build(BuildContext context) {
    final writable = widget.onChanged != null;
    return Column(children: [
      SwitchListTile(
        contentPadding: const EdgeInsets.only(left: 15),
        title: const Text('⌘ Command → Ctrl'),
        secondary: const Icon(Icons.keyboard_outlined),
        value: _enabled,
        onChanged: writable ? (on) => _update(() => _enabled = on) : null,
      ),
      if (_enabled) ...[
        LayoutBuilder(builder: (context, constraints) {
          final width = constraints.maxWidth;
          final columns =
              width >= 430 && MediaQuery.textScaleFactorOf(context) <= 1.2
                  ? 2
                  : 1;
          return Wrap(
            children: [
              for (final key in _letters.split(''))
                SizedBox(
                  width: width / columns,
                  child: CheckboxListTile(
                    controlAffinity: ListTileControlAffinity.leading,
                    contentPadding: const EdgeInsets.only(left: 8),
                    dense: true,
                    title: Text('⌘ $key   →   Ctrl + $key'),
                    value: _checked.contains(key),
                    onChanged: writable
                        ? (on) => _update(() {
                              if (on == true) {
                                _checked.add(key);
                              } else {
                                _checked.remove(key);
                              }
                            })
                        : null,
                  ),
                ),
            ],
          );
        }),
        Padding(
          padding: const EdgeInsets.only(left: 16),
          child: Row(children: [
            Text('${_checked.length} / ${_letters.length}'),
            const Spacer(),
            TextButton(
              onPressed: writable && _checked.length != _letters.length
                  ? () => _update(() => _checked.addAll(_letters.split('')))
                  : null,
              child: Text(widget.resetLabel),
            ),
          ]),
        ),
      ],
    ]);
  }
}
