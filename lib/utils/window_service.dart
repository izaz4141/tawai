import 'package:nadeko_ui/nadeko_ui.dart' as nadeko;
import 'package:tawai/utils/app_lifecycle.dart';
import 'package:tawai/utils/settings.dart';

export 'package:window_manager/window_manager.dart'
    show
        ListenerId,
        WindowEvent,
        WindowId,
        WindowMaximizedEvent,
        WindowRestoredEvent;

class WindowService extends nadeko.WindowService {
  WindowService._() : super(policy: const _TawaiWindowPolicy());

  static final WindowService instance = WindowService._();
}

class _TawaiWindowPolicy implements nadeko.WindowPolicy {
  const _TawaiWindowPolicy();

  @override
  bool get retreatToTray => SettingsManager.retreatToTray.value;

  @override
  Future<void> onCloseRequested() => closeApp();
}
