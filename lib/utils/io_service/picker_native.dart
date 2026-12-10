import 'package:flutter/widgets.dart';
import 'package:nadeko_ui/nadeko_ui.dart'
    show FolderPicker, PickerIO, createDefaultPickerIO;
import 'package:tawai/ui/widgets/dialog/folder_picker_dialog.dart';
import 'package:tawai/utils/settings.dart';

class TawaiFolderPicker implements FolderPicker {
  const TawaiFolderPicker();

  @override
  Future<String?> pick(BuildContext context, {String? startPath}) =>
      FolderPickerDialog.show(context, startPath: startPath);
}

PickerIO createPicker() => createDefaultPickerIO(
  isRemote: () => SettingsManager.isRemote,
  folderPicker: const TawaiFolderPicker(),
);
