import 'package:flutter/foundation.dart';
import 'package:nadeko_ui/nadeko_ui.dart' as nadeko;
import 'package:tawai/utils/settings.dart';
import 'package:tawai/utils/single_instance.dart';
import 'package:tawai/utils/window_service.dart';

void _showWindow() => WindowService.instance.focusWindow();

final nadeko.AppLifecycle _lifecycle = nadeko.AppLifecycle(
  flushPendingSaves: SettingsManager.flushPendingSaves,
  forceCloseWindow: () async => WindowService.instance.forceClose(),
  tray: nadeko.TrayService(
    config: nadeko.TrayConfig(
      appId: 'id.glicole.tawai',
      tooltip: 'Tawai',
      iconWindows: 'assets/icons/tawai-filled.png',
      iconOther: 'assets/icons/tawai-filled.svg',
      actions: [
        nadeko.TrayAction(id: 'show', label: 'Show', onSelected: _showWindow),
        nadeko.TrayAction(id: 'close', label: 'Close', onSelected: closeApp),
      ],
      onIconClicked: _showWindow,
    ),
  ),
  disposeSingleInstance: SingleInstance.dispose,
);

Future<void> initTray() => _lifecycle.initTray();

Future<void> removeTray() => _lifecycle.removeTray();

Future<void> cleanupIntegrations() async {
  if (kIsWeb) return;
  await _lifecycle.cleanupIntegrations();
}

Future<void> closeApp() async {
  if (kIsWeb) return;
  await _lifecycle.closeApp();
}
