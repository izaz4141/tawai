import 'package:material_ui/material_ui.dart';

import 'package:tawai/src/bindings/bindings.dart';
import 'package:nadeko_ui/nadeko_ui.dart' show AppTheme;
import 'package:tawai/ui/widgets/components/cached_network_image.dart';

class RecordingThumb extends StatelessWidget {
  const RecordingThumb({super.key, required this.recording});

  final DiscoveryRecording recording;

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    if (recording.cover != null) {
      return CachedNetworkImage(
        url: recording.cover!,
        fit: BoxFit.cover,
        placeholder: _fallback(colors),
      );
    }
    return _fallback(colors);
  }

  Widget _fallback(ColorScheme colors) {
    return Container(
      color: colors.surfaceContainerHighest,
      child: Icon(
        Icons.music_note,
        size: AppTheme.iconMD,
        color: colors.onSurfaceVariant,
      ),
    );
  }
}
