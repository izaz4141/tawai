import 'package:nadeko_ui/nadeko_ui.dart' as nadeko;
import 'package:tawai/models/audio_format.dart';
import 'package:tawai/utils/io_service/io_service.dart';

export 'package:nadeko_ui/nadeko_ui.dart'
    show FileAssociationService, FileTypeRegistry;

class _TawaiFileTypes implements nadeko.FileTypeRegistry {
  const _TawaiFileTypes();

  @override
  List<String> get extensions => audioBareExtensions;

  @override
  String get description => 'Tawai Audio File';

  @override
  String get progId => 'Tawai.Audio';
}

class FileAssociationServiceFactory {
  static final nadeko.FileAssociationService _service =
      nadeko.FileAssociationServiceFactory.create(
        registry: const _TawaiFileTypes(),
        io: IOServiceFactory.create(),
      );

  static nadeko.FileAssociationService create() => _service;
}
