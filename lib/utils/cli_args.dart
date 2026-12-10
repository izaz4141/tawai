import 'package:nadeko_ui/nadeko_ui.dart' as nadeko;
import 'package:tawai/models/audio_format.dart';
import 'package:tawai/utils/io_service/io_service.dart';

export 'package:nadeko_ui/nadeko_ui.dart'
    show
        CliAction,
        OpenTarget,
        OpenTargetService,
        RunNormally,
        ShowHelp,
        ShowVersion;

const String cliUsage = '''
Tawai - a music player and metadata manager.

Usage:
  tawai [options] [file...]

Options:
  -v, --version   Print the version and exit
  -h, --help      Show this help and exit

''';

/// Interprets the command line the OS handed to this process. Only call this
/// where a real filesystem exists, since confirming a local path goes through
/// [IOService].
Future<nadeko.CliAction> parseCliArgs(List<String> args, IOService io) =>
    nadeko.parseCliArgs(
      args,
      io,
      appName: 'Tawai',
      usage: cliUsage,
      isTarget: isAudioPath,
    );
