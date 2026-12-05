import 'package:material_ui/material_ui.dart';
import 'package:flutter/foundation.dart';

import 'package:tawai/ui/theme/app_theme.dart';

class ListTextField extends StatefulWidget {
  final String title;
  final String subtitle;
  final ValueListenable<String> valueListenable;
  final String? defaultValue;
  final bool isObscured;
  final Function(String)? onConfirm;
  final String? autofillHints;
  final TextInputType? keyboardType;
  final bool enabled;
  final bool confirmEnabled;
  final List<Widget>? suffixWidgets;
  final TextEditingController? controller;

  const ListTextField({
    super.key,
    required this.title,
    required this.subtitle,
    required this.valueListenable,
    this.defaultValue,
    this.isObscured = false,
    this.onConfirm,
    this.autofillHints,
    this.keyboardType,
    this.enabled = true,
    this.confirmEnabled = true,
    this.suffixWidgets,
    this.controller,
  });

  @override
  State<ListTextField> createState() => _ListTextFieldState();
}

class _ListTextFieldState extends State<ListTextField> {
  late TextEditingController _controller;
  late ValueNotifier<bool> _obscureNotifier;

  @override
  void initState() {
    super.initState();
    _controller =
        widget.controller ??
        TextEditingController(
          text: widget.isObscured ? '' : widget.valueListenable.value,
        );
    _obscureNotifier = ValueNotifier<bool>(widget.isObscured);
  }

  @override
  void dispose() {
    if (widget.controller == null) {
      _controller.dispose();
    }
    _obscureNotifier.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final colors = Theme.of(context).colorScheme;

    return ListTile(
      title: Text(widget.title, style: textTheme.bodyMedium),
      subtitle: Text(widget.subtitle, style: textTheme.bodySmall),
      trailing: SizedBox(
        width: 250 * AppTheme.spaceScale(context),
        child: ValueListenableBuilder<bool>(
          valueListenable: _obscureNotifier,
          builder: (context, obscureText, _) {
            return TextField(
              controller: _controller,
              obscureText: obscureText,
              keyboardType: widget.keyboardType,
              style: textTheme.bodyMedium,
              autofillHints: widget.autofillHints != null
                  ? [widget.autofillHints!]
                  : null,
              decoration: InputDecoration(
                contentPadding: EdgeInsets.symmetric(
                  horizontal: AppTheme.spaceSM * AppTheme.spaceScale(context),
                  vertical: AppTheme.spaceSM * AppTheme.spaceScale(context),
                ),
                border: const OutlineInputBorder(
                  borderRadius: BorderRadius.all(
                    Radius.circular(AppTheme.radiusSM),
                  ),
                ),
                suffixIcon: widget.enabled
                    ? Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          if (widget.isObscured)
                            IconButton(
                              icon: Icon(
                                obscureText
                                    ? Icons.visibility_off
                                    : Icons.visibility,
                              ),
                              iconSize:
                                  AppTheme.iconSM * AppTheme.iconScale(context),
                              onPressed: () => _obscureNotifier.value =
                                  !_obscureNotifier.value,
                            ),
                          if (widget.onConfirm != null)
                            IconButton(
                              icon: const Icon(
                                Icons.check,
                                color: Colors.green,
                              ),
                              iconSize:
                                  AppTheme.iconSM * AppTheme.iconScale(context),
                              tooltip: widget.confirmEnabled
                                  ? 'Save'
                                  : 'Test first — save is disabled until the '
                                        'test succeeds',
                              onPressed: widget.confirmEnabled
                                  ? () {
                                      widget.onConfirm!(_controller.text);
                                      FocusScope.of(context).unfocus();
                                    }
                                  : null,
                            ),
                          if (widget.defaultValue != null)
                            IconButton(
                              icon: Icon(
                                Icons.arrow_back,
                                color: colors.surface,
                              ),
                              iconSize:
                                  AppTheme.iconSM * AppTheme.iconScale(context),
                              onPressed: () {
                                if (widget.valueListenable
                                    is ValueNotifier<String>) {
                                  (widget.valueListenable
                                              as ValueNotifier<String>)
                                          .value =
                                      widget.defaultValue!;
                                }
                              },
                            ),
                          if (widget.suffixWidgets != null)
                            ...widget.suffixWidgets!,
                        ],
                      )
                    : null,
              ),
              enabled: widget.enabled,
              textInputAction: (widget.onConfirm == null)
                  ? TextInputAction.next
                  : TextInputAction.done,
              onSubmitted: widget.enabled
                  ? (val) {
                      if (widget.onConfirm != null && widget.confirmEnabled) {
                        widget.onConfirm!(val);
                      }
                    }
                  : null,
              onChanged: widget.enabled
                  ? (newValue) {
                      if (widget.onConfirm == null &&
                          widget.valueListenable is ValueNotifier<String>) {
                        (widget.valueListenable as ValueNotifier<String>)
                                .value =
                            newValue;
                      }
                    }
                  : null,
            );
          },
        ),
      ),
    );
  }
}
