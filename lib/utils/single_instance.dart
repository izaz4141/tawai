import 'package:nadeko_ui/nadeko_ui.dart' as nadeko;
import 'package:tawai/utils/io_service/io_service.dart';

class SingleInstance {
  static const String _lockFileName = '.instance_lock';

  static final IOService _io = IOServiceFactory.create();

  static final nadeko.SingleInstance _instance = nadeko.SingleInstance(
    io: _io,
    lockPath: () => nadeko.defaultLockPath(_io, _lockFileName),
  );

  /// Forwards [startupTargets] to a running instance and exits, or becomes the
  /// main instance and listens for later ones.
  static Future<void> init(
    void Function() onFocus,
    void Function(List<String> targets) onOpenTargets, {
    List<String> startupTargets = const [],
  }) => _instance.init(onFocus, onOpenTargets, startupTargets: startupTargets);

  static Future<void> dispose() => _instance.dispose();
}
