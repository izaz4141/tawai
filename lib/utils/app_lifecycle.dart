import 'dart:io';

import 'package:flutter/foundation.dart';
import 'package:tray_manager/tray_manager.dart';
import 'package:tawai/utils/settings.dart';
import 'package:tawai/utils/single_instance.dart';
import 'package:tawai/utils/window_service.dart';

class _TrayController {
  TrayIcon? _icon;
  Menu? _menu;

  Future<void> init() async {
    if (kIsWeb || _icon != null) return;

    final icon = TrayIcon.createWithIdentifier("id.glicole.tawai");
    if (icon == null) return;
    _icon = icon;

    final image = ImageAsset.fromAsset(
      Platform.isWindows
          ? 'assets/icons/tawai-filled.png'
          : 'assets/icons/tawai-filled.svg',
    );
    if (image != null) {
      icon.icon = image;
    }

    icon.setTooltip('Tawai');

    final menu = Menu.create();
    if (menu != null) {
      final showItem = MenuItem.createWithLabelAndType(
        'Show',
        MenuItemType.normal,
      );
      final exitItem = MenuItem.createWithLabelAndType(
        'Close',
        MenuItemType.normal,
      );

      showItem?.addListener((event) {
        if (event is MenuItemClickedEvent) _showWindow();
      });
      exitItem?.addListener((event) async {
        if (event is MenuItemClickedEvent) await closeApp();
      });

      menu.addItem(showItem);
      menu.addItem(exitItem);
      icon.setContextMenu(menu);
      _menu = menu;
    }

    icon.setContextMenuTrigger(ContextMenuTrigger.rightClicked);
    icon.addListener((event) {
      if (event is TrayIconClickedEvent) _showWindow();
    });
    icon.setVisible(true);
  }

  Future<void> dispose() async {
    if (kIsWeb) return;
    _icon?.dispose();
    _menu?.dispose();
    _icon = null;
    _menu = null;
  }

  void _showWindow() {
    final window = WindowService.instance;
    window.focusWindow();
  }
}

final _tray = _TrayController();

Future<void> initTray() => _tray.init();

Future<void> removeTray() => _tray.dispose();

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
