export 'package:nadeko_ui/nadeko_ui.dart'
    show
        basename,
        camelToSnake,
        decodeBytes,
        extension,
        formatBytes,
        formatDuration,
        formatSpeed,
        formatTimestamp,
        getDeviceId,
        isLocalHost,
        isUrl,
        pathStyling,
        snakeToCamel;

import 'package:tawai/utils/io_service/io_service.dart';

/// Searches XDG application directories for a Tawai `.desktop` file.
/// Returns the basename **without** the `.desktop` extension
Future<String?> findTawaiDesktopEntry() async {
  final ioService = IOServiceFactory.create();
  final home = ioService.getEnv('HOME');
  if (home == null) return null;

  final dataHome = ioService.getEnv('XDG_DATA_HOME') ?? '$home/.local/share';
  final dataDirs =
      ioService.getEnv('XDG_DATA_DIRS') ?? '/usr/local/share:/usr/share';

  // Search order matters: user-installed files should win over system ones.
  final searchDirs = <String>[
    '$dataHome/applications',
    for (final dir in dataDirs.split(':'))
      if (dir.isNotEmpty) '$dir/applications',
  ];

  const exactNames = <String>[
    'tawai.desktop',
    'Tawai.desktop',
    'TAWAI.desktop',
    'id.glicole.tawai.desktop',
    'Tawai-AM.desktop', // AppMan
    'tawai-AM.desktop',
  ];

  for (final dir in searchDirs) {
    for (final fileName in exactNames) {
      if (await ioService.fileExists('$dir/$fileName')) {
        return fileName.substring(0, fileName.length - '.desktop'.length);
      }
    }
  }
  return null;
}
