import 'package:nadeko_ui/nadeko_ui.dart';
import 'package:tawai/utils/io_service/picker.dart';

export 'package:nadeko_ui/nadeko_ui.dart'
    show IOService, PickFileResult, directoryPathFromUri;

class IOServiceFactory {
  static final IOService _instance = createIOService(
    picker: createPicker(),
    settingsPrefix: 'tawai.settings.',
  );

  static IOService create() => _instance;
}
