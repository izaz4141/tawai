import 'dart:io';
import 'package:flutter/foundation.dart';
import 'package:tray_manager/tray_manager.dart';
import 'package:tawai/utils/single_instance.dart';
import 'package:tawai/utils/settings.dart';
import 'package:tawai/utils/window_service.dart';

final _trayListener = _AppTrayListener();

class _AppTrayListener extends TrayListener {
  @override
  void onTrayIconMouseDown() {
    final window = WindowService.instance;
    window.show();
    window.restore();
    window.focus();
  }

  @override
  void onTrayIconRightMouseDown() {
    if (!kIsWeb && !Platform.isLinux) {
      trayManager.popUpContextMenu();
    }
  }

  @override
  void onTrayMenuItemClick(MenuItem menuItem) async {
    if (menuItem.key == 'show') {
      final window = WindowService.instance;
      window.show();
      window.restore();
      window.focus();
    } else if (menuItem.key == 'exit') {
      await closeApp();
    }
  }
}

Future<void> initTray() async {
  if (kIsWeb) return;
  await trayManager.setIcon(
    Platform.isWindows
        ? 'assets/icons/tawai-filled.ico'
        : 'assets/icons/tawai-filled.svg',
  );
  if (!Platform.isLinux) {
    await trayManager.setToolTip(
      'Tawai',
    ); // tooltip works only on supported platforms
  }
  await trayManager.setContextMenu(
    Menu(
      items: [
        MenuItem(key: 'show', label: 'Show'),
        MenuItem(key: 'exit', label: 'Close'),
      ],
    ),
  );
  trayManager.addListener(_trayListener);
}

Future<void> removeTray() async {
  trayManager.removeListener(_trayListener);
  await trayManager.destroy();
}

Future<void> cleanupIntegrations() async {
  if (kIsWeb) return;
  await SingleInstance.dispose();
  await removeTray();
}

Future<void> closeApp() async {
  if (kIsWeb) return;
  // Write everything still pending before the window goes away.
  await SettingsManager.flushPendingSaves();
  await cleanupIntegrations();
  WindowService.instance.forceClose();
}
