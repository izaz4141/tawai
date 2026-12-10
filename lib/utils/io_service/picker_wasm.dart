import 'package:nadeko_ui/nadeko_ui.dart' show PickerIO, createDefaultPickerIO;
import 'package:tawai/ui/widgets/dialog/folder_picker_dialog.dart';

PickerIO createPicker() => createDefaultPickerIO(
  directoryPicker: (context, initialPath) =>
      FolderPickerDialog.show(context, startPath: initialPath),
);
