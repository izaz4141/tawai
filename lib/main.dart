import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:rinf/rinf.dart';
import 'package:tawai/models/account.dart';
import 'package:tawai/models/user.dart';
import 'package:tawai/services/audio_handler.dart';
import 'package:tawai/services/playback_service.dart';
import 'package:tawai/services/shared_intent_service.dart';
import 'package:tawai/src/bindings/bindings.dart';
import 'package:tawai/ui/app.dart';
import 'package:tawai/utils/api_service.dart';
import 'package:tawai/utils/app_lifecycle.dart';
import 'package:tawai/utils/bridge_service.dart';
import 'package:tawai/utils/cli_args.dart';
import 'package:tawai/utils/file_association_service.dart';
import 'package:tawai/utils/helper.dart';
import 'package:tawai/utils/io_service.dart';
import 'package:tawai/utils/log_service.dart';
import 'package:tawai/utils/logger.dart';
import 'package:tawai/utils/platform_service.dart';
import 'package:tawai/utils/rinf_service.dart';
import 'package:tawai/utils/settings.dart';
import 'package:tawai/utils/single_instance.dart';
import 'package:tawai/utils/system_service.dart';
import 'package:tawai/utils/updater.dart';
import 'package:window_manager/window_manager.dart';

final _windowListener = _WindowListener();

Future<void> main(List<String> args) async {
  runZonedGuarded(
    () async {
      WidgetsFlutterBinding.ensureInitialized();

      LicenseRegistry.addLicense(() async* {
        final licenseText = await rootBundle.loadString(
          'assets/licenses/AGPLv3-LICENSE',
        );
        yield LicenseEntryWithLineBreaks(['Tawai'], licenseText);
      });

      if (!kIsWeb) {
        await LogService.init();
        await initializeRust(assignRustSignal);
        initRustSignalLogger();
      }

      if (!kIsWeb) {
        await cleanupOldFiles();
        final io = IOServiceFactory.create();
        final home = await io.getConfigDir();
        final deviceId = await getDeviceId();
        if (!await BridgeService.instance.setTawaiHome(home, deviceId)) {
          log(
            'Failed to initialize Tawai home at $home',
            level: LogLevel.error,
          );
          io.exit(1);
          return;
        }
        if (!await BridgeService.instance.initDatabase()) {
          log('Failed to initialize the database', level: LogLevel.error);
          io.exit(1);
          return;
        }
      }

      await APIService.instance.init();
      await SettingsManager.init();
      await SystemService().init();

      if (PlatformService.isDesktop) {
        final action = await parseCliArgs(args, IOServiceFactory.create());
        await action.run();
        if (action is OpenTarget) {
          OpenTargetService.instance.setStartupTargets(action.targets);
        }

        OpenTargetService.instance.targets.listen(_openTargets);

        await SingleInstance.init(
          () async {
            await PlatformService().focusWindow();
          },
          _openTargets,
          startupTargets: const [],
        );
        final startupTargets = OpenTargetService.instance.takeStartupTargets();
        if (startupTargets != null && startupTargets.isNotEmpty) {
          _openTargets(startupTargets);
        }
        await _ensureFileAssociationRegistered();
      }

      if (!kIsWeb) {
        BridgeService.instance.startServer(
          port: SettingsManager.serverPort.value,
        );

        final users = await RinfService.instance.listUsers();
        if (users.isNotEmpty && SettingsManager.accounts.value.isEmpty) {
          final accounts = users
              .map(
                (u) => Account(
                  id: u.id,
                  host: '127.0.0.1',
                  port: SettingsManager.serverPort.value,
                  username: u.username,
                  displayName: u.displayName,
                  label: '${u.username}@localhost',
                  role: u.role,
                  apiKey: u.apiKey,
                ),
              )
              .toList();
          SettingsManager.accounts.value = accounts;
          await SettingsManager.saveAll();
        }

        await _resolveCurrentUser();
        await SettingsManager.loadAllUserSettings();
        SettingsManager.currentUserId.addListener(
          () => SettingsManager.loadAllUserSettings(),
        );
        await RinfService.instance.startPeriodicScan();
      }

      PlaybackService.instance.init();

      if (PlatformService.isAndroid) {
        SharedIntentService.instance.init();
      }

      if (kIsWeb || PlatformService.isAndroid || PlatformService.isLinux) {
        try {
          PlaybackService.instance.audioHandler =
              await TawaiAudioHandler.init();
        } catch (e, stack) {
          log(
            'AudioService initialization failed: $e\n$stack',
            level: LogLevel.error,
          );
        }
      }

      if (PlatformService.isDesktop) {
        await PlatformService().initWindow(
          listener: _windowListener,
          onReady: () async {
            await PlatformService().focusWindow();
          },
        );

        if (SettingsManager.retreatToTray.value) {
          await initTray();
        }

        SettingsManager.retreatToTray.addListener(() async {
          if (SettingsManager.retreatToTray.value) {
            await initTray();
          } else {
            await removeTray();
          }
        });
      }

      runApp(const Tawai());
    },
    (error, stack) {
      log('Error: $error', level: LogLevel.error);
      log('Stack: $stack', level: LogLevel.error);
    },
    zoneSpecification: ZoneSpecification(
      print: (Zone self, ZoneDelegate parent, Zone zone, String line) {
        LogService.recordLog(line);
        parent.print(zone, line);
      },
    ),
  );
}

/// Plays audio files the desktop environment handed us, whether they came from
/// our own command line or from a second instance forwarding them.
Future<void> _openTargets(List<String> targets) async {
  if (targets.isEmpty) return;
  try {
    final played = await PlaybackService.instance.playExternalFiles(targets);
    if (!played) {
      log('Could not play: ${targets.join(', ')}', level: LogLevel.error);
    }
  } catch (e, s) {
    log('Failed to open ${targets.join(', ')}: $e\n$s', level: LogLevel.error);
  }
}

Future<void> _ensureFileAssociationRegistered() async {
  try {
    final service = FileAssociationServiceFactory.create();
    if (!service.isRegistered()) {
      await service.register();
    }
  } catch (e, s) {
    // Never let a registry problem stop the app from starting.
    log('File association setup failed: $e\n$s', level: LogLevel.error);
  }
}

Future<void> _resolveCurrentUser() async {
  final epoch = SettingsManager.beginSessionTransition();
  final savedId = SettingsManager.currentUserId.value;
  if (savedId != null && savedId.isNotEmpty) {
    Account? account;
    for (final a in SettingsManager.accounts.value) {
      if (a.id == savedId) {
        account = a;
        break;
      }
    }
    if (account != null && !isLocalHost(account.host)) {
      SettingsManager.serverHost.value = account.host;
      SettingsManager.serverPort.value = account.port;
      SettingsManager.currentUser.value = User(
        id: account.id,
        username: account.username,
        displayName: account.displayName,
        apiKey: account.apiKey,
        role: account.role,
      );
      SettingsManager.currentUserId.value = account.id;
      if (!SettingsManager.requireLogin.value) {
        final outcome = await SettingsManager.signInStoredAccount(
          account,
          epoch: epoch,
        );
        if (!SettingsManager.isCurrentSession(epoch)) return;
        if (outcome == StoredSignInOutcome.failed &&
            account.apiKey.isNotEmpty) {
          SettingsManager.isLoggedIn.value = true;
        }
      }
      if (!SettingsManager.isCurrentSession(epoch)) return;
      await SettingsManager.loadFromBackend();
      if (!SettingsManager.isCurrentSession(epoch)) return;
      await SettingsManager.attachAutoSave();
      APIService.instance.restartPolling();
      return;
    }
    final user = await RinfService.instance.getUserById(savedId);
    if (user.found) {
      SettingsManager.currentUser.value = User(
        id: user.userId,
        username: user.username,
        displayName: user.displayName,
        role: user.role,
      );
      return;
    }
  }
  final accounts = SettingsManager.accounts.value;
  if (accounts.isNotEmpty) {
    final username = accounts.first.username;
    final user = await RinfService.instance.getUserByUsername(username);
    if (user.found) {
      SettingsManager.currentUser.value = User(
        id: user.userId,
        username: user.username,
        displayName: user.displayName,
        role: user.role,
      );
      SettingsManager.currentUserId.value = user.userId;
      await SettingsManager.saveAll();
      return;
    }
  }
}

class _WindowListener extends WindowListener {
  @override
  void onWindowClose() async {
    if (SettingsManager.retreatToTray.value) {
      if (PlatformService.isDesktop) {
        await PlatformService().hideWindow();
      }
    } else {
      await closeApp();
    }
  }
}
