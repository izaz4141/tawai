import 'package:material_ui/material_ui.dart';
import 'package:tawai/utils/window_service.dart';

class WindowControls extends StatefulWidget {
  const WindowControls({super.key, this.windowId});

  final WindowId? windowId;

  @override
  State<WindowControls> createState() => _WindowControlsState();
}

class _WindowControlsState extends State<WindowControls> {
  ListenerId? _listenerId;
  WindowId? _subscribedWindowId;
  bool _isMaximized = false;

  @override
  void initState() {
    super.initState();
    _subscribe();
  }

  @override
  void didUpdateWidget(covariant WindowControls oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.windowId != widget.windowId) {
      _unsubscribe();
      _subscribe();
    }
  }

  @override
  void dispose() {
    _unsubscribe();
    super.dispose();
  }

  void _subscribe() {
    final service = WindowService.instance;
    _subscribedWindowId = widget.windowId;
    _isMaximized = service.window(id: widget.windowId)?.isMaximized ?? false;
    _listenerId = service.addListener(_onWindowEvent, id: widget.windowId);
  }

  void _unsubscribe() {
    final listenerId = _listenerId;
    if (listenerId != null) {
      WindowService.instance.removeListener(
        listenerId,
        id: _subscribedWindowId,
      );
    }
    _listenerId = null;
    _subscribedWindowId = null;
  }

  void _onWindowEvent(WindowEvent event) {
    if (event is! WindowMaximizedEvent && event is! WindowRestoredEvent) {
      return;
    }

    final isMaximized =
        WindowService.instance.window(id: widget.windowId)?.isMaximized ??
        false;
    if (mounted && isMaximized != _isMaximized) {
      setState(() => _isMaximized = isMaximized);
    }
  }

  Widget _buildButton({
    required IconData icon,
    required VoidCallback onPressed,
    Color? hoverColor,
    required ColorScheme colors,
  }) {
    return InkWell(
      onTap: onPressed,
      hoverColor: hoverColor ?? colors.onSurface.withAlpha(26),
      child: SizedBox(
        width: kToolbarHeight,
        height: kToolbarHeight,
        child: Icon(icon, color: colors.onSurface),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final service = WindowService.instance;

    return Row(
      children: [
        _buildButton(
          icon: Icons.minimize_rounded,
          onPressed: () => service.minimize(id: widget.windowId),
          colors: colors,
        ),
        _buildButton(
          icon: _isMaximized
              ? Icons.filter_none_rounded
              : Icons.crop_square_rounded,
          onPressed: () {
            if (_isMaximized) {
              service.unmaximize(id: widget.windowId);
            } else {
              service.maximize(id: widget.windowId);
            }
          },
          colors: colors,
        ),
        _buildButton(
          icon: Icons.close_rounded,
          onPressed: () {
            service.close(id: widget.windowId);
          },
          hoverColor: colors.error.withAlpha(26),
          colors: colors,
        ),
      ],
    );
  }
}
