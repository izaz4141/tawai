import 'dart:async';

import 'package:material_ui/material_ui.dart';

import 'package:tawai/src/bindings/bindings.dart';
import 'package:tawai/services/scan_service.dart';
import 'package:nadeko_ui/nadeko_ui.dart'
    show
        AppTheme,
        SectionHeader,
        AppSnackBar,
        SnackType,
        EmptyState,
        ListDropdown,
        ListSwitch;
import 'package:tawai/ui/widgets/dialog/library_source_dialog.dart';
import 'package:tawai/ui/widgets/dialog/naming_format.dart';
import 'package:tawai/utils/bridge_service.dart';
import 'package:tawai/utils/listenbrainz_state.dart';
import 'package:tawai/utils/settings.dart';
import 'package:tawai/models/recommendation_source.dart';

class SettingsLibraryTab extends StatefulWidget {
  const SettingsLibraryTab({super.key});

  @override
  State<SettingsLibraryTab> createState() => _SettingsLibraryTabState();
}

class _SettingsLibraryTabState extends State<SettingsLibraryTab> {
  List<LibrarySourceInfo> _sources = [];
  String? _removingSourceId;

  @override
  void initState() {
    super.initState();
    _loadSources();
    unawaited(ListenBrainzState.instance.validateSavedToken());
    SettingsManager.listenbrainzToken.addListener(_onTokenChanged);
    ScanService.instance.acquire();
    ScanService.instance.isScanning.addListener(_onScanStateChanged);
  }

  @override
  void dispose() {
    SettingsManager.listenbrainzToken.removeListener(_onTokenChanged);
    ScanService.instance.isScanning.removeListener(_onScanStateChanged);
    ScanService.instance.release();
    super.dispose();
  }

  void _onTokenChanged() {
    unawaited(ListenBrainzState.instance.validateSavedToken());
  }

  void _onScanStateChanged() {
    if (!ScanService.instance.isScanning.value && mounted) {
      _loadSources();
    }
  }

  Future<void> _loadSources() async {
    final sources = await ScanService.instance.getLibrarySources();
    if (mounted) {
      setState(() {
        _sources = sources;
      });
    }
  }

  Future<void> _showAddSourceDialog() async {
    final results = await showDialog<List<LibrarySourceFormResult>>(
      context: context,
      builder: (context) => const LibrarySourceDialog(),
    );
    if (results == null || results.isEmpty) return;

    bool anyAdded = false;
    for (final result in results) {
      final added = await ScanService.instance.addSource(
        result.urls,
        result.name,
        sourceType: result.sourceType,
        accessRule: result.accessRule ?? 'all',
        rules: result.rules,
      );
      if (added) anyAdded = true;
    }
    if (anyAdded) await _loadSources();
  }

  Future<void> _editSource(LibrarySourceInfo source) async {
    final results = await showDialog<List<LibrarySourceFormResult>>(
      context: context,
      builder: (context) => LibrarySourceDialog(source: source),
    );
    if (results == null || results.isEmpty || !mounted) return;
    final result = results.first;
    try {
      final ok = await ScanService.instance.updateSource(
        source.id,
        name: result.name,
        accessRule: result.accessRule,
        rules: result.rules,
      );
      if (!mounted) return;
      if (ok) {
        await _loadSources();
        if (!mounted) return;
        AppSnackBar.show(
          context,
          'Source "${result.name}" updated',
          type: SnackType.success,
        );
      } else {
        AppSnackBar.show(
          context,
          'Failed to update source "${result.name}"',
          type: SnackType.error,
        );
      }
    } catch (e) {
      if (mounted) {
        AppSnackBar.show(
          context,
          'Failed to update source "${result.name}": $e',
          type: SnackType.error,
        );
      }
    }
  }

  Future<void> _removeSource(LibrarySourceInfo source) async {
    if (_removingSourceId != null) return;
    final sourceName = source.name.isNotEmpty
        ? source.name
        : (source.urls.isNotEmpty ? redactSourceUrl(source.urls.first) : '');
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) {
        final colorScheme = Theme.of(ctx).colorScheme;
        return AlertDialog(
          title: const Text('Remove Source'),
          content: Text(
            'Remove "$sourceName" as a library source? '
            'All tracks from this source will be removed from your library.',
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, false),
              child: const Text('Cancel'),
            ),
            FilledButton(
              style: FilledButton.styleFrom(
                backgroundColor: colorScheme.error,
                foregroundColor: colorScheme.onError,
              ),
              onPressed: () => Navigator.pop(ctx, true),
              child: const Text('Remove'),
            ),
          ],
        );
      },
    );
    if (confirmed != true || !mounted) return;

    setState(() => _removingSourceId = source.id);
    try {
      final ok = await ScanService.instance.removeSource(source.id);
      if (!mounted) return;
      if (ok) {
        await _loadSources();
        if (!mounted) return;
        AppSnackBar.show(
          context,
          'Remove source "$sourceName" succeeded',
          type: SnackType.success,
        );
      } else {
        AppSnackBar.show(
          context,
          'Failed to remove source "$sourceName"',
          type: SnackType.error,
        );
      }
    } catch (e) {
      if (mounted) {
        AppSnackBar.show(
          context,
          'Failed to remove source "$sourceName": $e',
          type: SnackType.error,
        );
      }
    } finally {
      if (mounted) {
        setState(() => _removingSourceId = null);
      }
    }
  }

  Future<void> _syncRecommendations(String includedKeys) async {
    await BridgeService.instance.syncRecs(includedKeys: includedKeys);
    if (mounted) await _loadSources();
  }

  Future<void> _showForceRescanDialog() async {
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('Force Rescan'),
        content: const Text(
          'This will clear your entire library and re-scan all configured music folders.',
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: const Text('Cancel'),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: const Text('Rescan'),
          ),
        ],
      ),
    );
    if (confirmed == true && mounted) {
      ScanService.instance.forceRescan();
    }
  }

  double? _progressValue(ScanProgressSignal p) {
    const totalPhases = 6;
    final idx = _stageIndex(p.stage);
    if (idx < 0) return null;
    if (idx >= totalPhases) return 1.0;
    if (p.stage == 'scanning' && p.totalFiles > 0) {
      return (idx + p.filesScanned / p.totalFiles) / totalPhases;
    }
    return idx / totalPhases;
  }

  int _stageIndex(String stage) {
    const stages = [
      'enumerating',
      'comparing',
      'diffing',
      'scanning',
      'cleaning',
      'cover_update',
      'done',
    ];
    return stages.indexOf(stage);
  }

  String _stageLabel(ScanProgressSignal p) {
    final src = p.currentSource.isNotEmpty ? '${p.currentSource} — ' : '';
    switch (p.stage) {
      case 'enumerating':
        return '${src}Phase 1/6 — Enumerating files...';
      case 'comparing':
        return '${src}Phase 2/6 — Comparing with database...';
      case 'diffing':
        return '${src}Phase 3/6 — Computing differences...';
      case 'scanning':
        {
          final sub = p.totalFiles > 0
              ? ' (${p.filesScanned}/${p.totalFiles})'
              : '';
          return '${src}Phase 4/6 — Scanning files$sub...';
        }
      case 'cleaning':
        return '${src}Phase 5/6 — Cleaning removed files...';
      case 'cover_update':
        return '${src}Phase 6/6 — Updating album covers...';
      case 'done':
        return 'Scan complete';
      default:
        return p.stage;
    }
  }

  Widget _resultChip(Color color, IconData icon, String label, String hint) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        Icon(
          icon,
          size: AppTheme.iconSM * AppTheme.iconScale(context),
          color: color,
        ),
        SizedBox(width: AppTheme.spaceXS * AppTheme.spaceScale(context)),
        Text(
          label,
          style: TextStyle(
            fontSize: AppTheme.textSM * AppTheme.textScale(context),
            fontWeight: FontWeight.w600,
            color: color,
          ),
        ),
        SizedBox(width: AppTheme.spaceXS * AppTheme.spaceScale(context)),
        Text(
          hint,
          style: TextStyle(
            fontSize: AppTheme.textSM * AppTheme.textScale(context),
            color: color.withValues(alpha: 0.7),
          ),
        ),
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final colorScheme = Theme.of(context).colorScheme;

    return ListView(
      padding: EdgeInsets.symmetric(
        horizontal: AppTheme.spaceLG * AppTheme.spaceScale(context),
        vertical: AppTheme.spaceLG,
      ),
      children: [
        const SectionHeader(
          title: 'Library',
          leading: Icon(Icons.library_music),
        ),
        if (_sources.isEmpty)
          const EmptyState(
            icon: Icons.library_music_outlined,
            message:
                'No library sources configured. Add folders or remote '
                'libraries containing your music files.',
            compact: true,
          )
        else
          ...List.generate(_sources.length, (i) {
            final source = _sources[i];
            final currentUser = SettingsManager.currentUser.value;
            final canEdit =
                currentUser != null &&
                (currentUser.role == 'admin' ||
                    currentUser.id == source.ownerId);
            final isLocal = source.sourceType == 'local';
            final icon = isLocal
                ? Icons.folder_outlined
                : source.sourceType == 'tawai'
                ? Icons.cloud_outlined
                : Icons.dns_outlined;
            return Card(
              margin: EdgeInsets.symmetric(
                vertical: AppTheme.spaceXS * AppTheme.spaceScale(context),
              ),
              child: ListTile(
                leading: Icon(icon, color: colorScheme.primary),
                title: Row(
                  children: [
                    Expanded(
                      child: Text(
                        source.name.isNotEmpty
                            ? source.name
                            : (source.urls.isNotEmpty
                                  ? redactSourceUrl(source.urls.first)
                                  : ''),
                        style: textTheme.bodyMedium,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    SizedBox(
                      width: AppTheme.spaceSM * AppTheme.spaceScale(context),
                    ),
                    Container(
                      padding: EdgeInsets.symmetric(
                        horizontal:
                            AppTheme.spaceSM * AppTheme.spaceScale(context),
                        vertical:
                            AppTheme.spaceXS * AppTheme.spaceScale(context),
                      ),
                      decoration: BoxDecoration(
                        color: colorScheme.secondaryContainer,
                        borderRadius: BorderRadius.circular(
                          AppTheme.radiusSM * AppTheme.radiusScale(context),
                        ),
                      ),
                      child: Text(
                        source.sourceType,
                        style: textTheme.labelSmall?.copyWith(
                          color: colorScheme.onSecondaryContainer,
                        ),
                      ),
                    ),
                  ],
                ),
                subtitle: Text(
                  source.urls.map(redactSourceUrl).join(' → '),
                  style: textTheme.bodySmall,
                  overflow: TextOverflow.ellipsis,
                ),
                trailing: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (canEdit)
                      IconButton(
                        icon: const Icon(Icons.edit_outlined),
                        onPressed: _removingSourceId != null
                            ? null
                            : () => _editSource(source),
                        tooltip: 'Edit source',
                      ),
                    IconButton(
                      icon: _removingSourceId == source.id
                          ? SizedBox(
                              width:
                                  AppTheme.spaceSM *
                                  2 *
                                  AppTheme.spaceScale(context),
                              height:
                                  AppTheme.spaceSM *
                                  2 *
                                  AppTheme.spaceScale(context),
                              child: const CircularProgressIndicator(
                                strokeWidth: 2,
                              ),
                            )
                          : Icon(
                              Icons.remove_circle_outline,
                              color: colorScheme.error,
                            ),
                      onPressed: _removingSourceId != null
                          ? null
                          : () => _removeSource(source),
                      tooltip: 'Remove source',
                    ),
                  ],
                ),
              ),
            );
          }),
        SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
        OutlinedButton.icon(
          onPressed: _showAddSourceDialog,
          icon: const Icon(Icons.add),
          label: const Text('Add Source'),
        ),
        SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
        ListenableBuilder(
          listenable: Listenable.merge([
            ScanService.instance.isScanning,
            ScanService.instance.progress,
          ]),
          builder: (context, _) {
            final s = ScanService.instance;
            final scanning = s.isScanning.value;
            final p = s.progress.value;
            return Column(
              children: [
                Row(
                  children: [
                    Expanded(
                      child: FilledButton.tonalIcon(
                        onPressed: scanning
                            ? null
                            : ScanService.instance.incrementalScan,
                        icon: const Icon(Icons.playlist_add_check_outlined),
                        label: const Text('Incremental Scan'),
                      ),
                    ),
                    SizedBox(
                      width: AppTheme.spaceSM * AppTheme.spaceScale(context),
                    ),
                    Expanded(
                      child: FilledButton.tonalIcon(
                        onPressed: scanning ? null : _showForceRescanDialog,
                        icon: const Icon(Icons.refresh),
                        label: const Text('Force Rescan'),
                      ),
                    ),
                  ],
                ),
                if (scanning && p != null) ...[
                  Padding(
                    padding: EdgeInsets.only(
                      top: AppTheme.spaceSM * AppTheme.spaceScale(context),
                    ),
                    child: LinearProgressIndicator(value: _progressValue(p)),
                  ),
                  Padding(
                    padding: EdgeInsets.only(
                      top: AppTheme.spaceXS * AppTheme.spaceScale(context),
                    ),
                    child: Text(
                      _stageLabel(p),
                      style: textTheme.bodySmall?.copyWith(
                        color: colorScheme.onSurfaceVariant,
                      ),
                    ),
                  ),
                  if (p.stage == 'scanning' && p.currentFile.isNotEmpty)
                    Padding(
                      padding: EdgeInsets.only(
                        top: AppTheme.spaceXS * AppTheme.spaceScale(context),
                      ),
                      child: Text(
                        p.currentFile,
                        style: textTheme.bodySmall?.copyWith(
                          color: colorScheme.onSurfaceVariant.withValues(
                            alpha: 0.6,
                          ),
                        ),
                        overflow: TextOverflow.ellipsis,
                        maxLines: 1,
                      ),
                    ),
                  if (p.stage == 'done') ...[
                    SizedBox(
                      height: AppTheme.spaceXS * AppTheme.spaceScale(context),
                    ),
                    Row(
                      children: [
                        _resultChip(
                          colorScheme.primary,
                          Icons.library_music_outlined,
                          '${p.tracksFound}',
                          'Found',
                        ),
                        SizedBox(
                          width:
                              AppTheme.spaceSM * AppTheme.spaceScale(context),
                        ),
                        _resultChip(
                          colorScheme.tertiary,
                          Icons.add_circle_outline,
                          '${p.newTracks}',
                          'New',
                        ),
                        SizedBox(
                          width:
                              AppTheme.spaceSM * AppTheme.spaceScale(context),
                        ),
                        _resultChip(
                          colorScheme.error,
                          Icons.repeat,
                          '${p.duplicates}',
                          'Dups',
                        ),
                        SizedBox(
                          width:
                              AppTheme.spaceSM * AppTheme.spaceScale(context),
                        ),
                        _resultChip(
                          colorScheme.secondary,
                          Icons.delete_outline,
                          '${p.deleted}',
                          'Deleted',
                        ),
                      ],
                    ),
                  ],
                ],
              ],
            );
          },
        ),

        SizedBox(height: AppTheme.spaceLG * AppTheme.spaceScale(context)),
        Text(
          'Tawai will scan local folders and remote libraries for music files.',
          style: textTheme.bodySmall?.copyWith(
            color: colorScheme.onSurfaceVariant,
          ),
        ),

        SizedBox(height: AppTheme.spaceXL * AppTheme.spaceScale(context)),

        // Organization section
        const SectionHeader(title: 'Organization', leading: Icon(Icons.tag)),
        SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
        ValueListenableBuilder(
          valueListenable: SettingsManager.currentUser,
          builder: (context, user, _) {
            if (user?.role != 'admin') return const SizedBox.shrink();
            return ListDropdown(
              title: 'Naming Format',
              subtitle: 'Pattern for organizing files.',
              valueListenable: SettingsManager.namingPattern,
              items: [
                DropdownMenuItem(
                  value: SettingsManager.defaultNamingPattern,
                  child: Text('Picard-style'),
                ),
                DropdownMenuItem(
                  value: '{album}{album_disambiguation? (|)}/{album_artist?|_}{album?|_}{disc_prefix}{track_padded}_{title}',
                  child: Text('Album/DirPrefix_TrackNo_Title'),
                ),
                DropdownMenuItem(
                  value: '{artist}/{album}/{track_padded} - {title}',
                  child: Text('Artist/Album/## - Title'),
                ),
                DropdownMenuItem(
                  value: '{artist}/{album}/{track_padded} {title}',
                  child: Text('Artist/Album/## Title'),
                ),
                DropdownMenuItem(
                  value: '{artist} - {track_padded} - {title}',
                  child: Text('Artist - ## - Title'),
                ),
                DropdownMenuItem(
                  value: '{track_padded} - {title}',
                  child: Text('## - Title'),
                ),
                DropdownMenuItem(
                  value: '{artist} - {album}/{track_padded} - {title}',
                  child: Text('Artist - Album/## - Title'),
                ),
              ],
              editable: true,
              enabled: true,
              suffixWidgets: [
                IconButton(
                  icon: Icon(
                    Icons.help_outline,
                    size: AppTheme.iconMD * AppTheme.iconScale(context),
                  ),
                  tooltip: 'Naming Format Help',
                  onPressed: () => showNamingFormatHelpDialog(context),
                ),
              ],
              onChange: (v) {
                SettingsManager.namingPattern.value = v;
              },
            );
          },
        ),
        SizedBox(height: AppTheme.spaceLG * AppTheme.spaceScale(context)),
        ListSwitch(
          title: 'Prefer synced lyrics',
          subtitle:
              'When available, prefer synced (timed) lyrics over plain text',
          valueListenable: SettingsManager.lyricsPrefersync,
          onChanged: (v) => SettingsManager.saveUserSetting(
            SettingsManager.lyricsPrefersync,
            'lyrics_prefersync',
            v,
          ),
        ),
        SizedBox(height: AppTheme.spaceLG * AppTheme.spaceScale(context)),
        Text(
          'The naming format is applied during file organization. '
          'Lyrics preference affects which lyrics format is fetched from providers.',
          style: textTheme.bodySmall?.copyWith(
            color: Theme.of(context).colorScheme.onSurfaceVariant,
          ),
        ),

        SizedBox(height: AppTheme.spaceXL * AppTheme.spaceScale(context)),

        // Recommendations section
        const SectionHeader(
          title: 'Recommendations',
          leading: Icon(Icons.explore),
        ),
        SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
        Text(
          'Select ListenBrainz recommendation types to include as library '
          'sources. Their tracks will appear in the library and can be '
          'played via yt-dlp.',
          style: textTheme.bodySmall?.copyWith(
            color: colorScheme.onSurfaceVariant,
          ),
        ),
        ValueListenableBuilder<bool>(
          valueListenable: ListenBrainzState.instance.savedTokenValid,
          builder: (context, valid, _) {
            if (valid) return const SizedBox.shrink();
            return Padding(
              padding: EdgeInsets.only(
                top: AppTheme.spaceSM * AppTheme.spaceScale(context),
              ),
              child: Text(
                'Add a valid ListenBrainz token in Connections to enable '
                'recommendations.',
                style: textTheme.bodySmall?.copyWith(color: colorScheme.error),
              ),
            );
          },
        ),
        SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
        ListenableBuilder(
          listenable: Listenable.merge([
            SettingsManager.includedRecommendations,
            ListenBrainzState.instance.savedTokenValid,
          ]),
          builder: (context, _) {
            final raw = SettingsManager.includedRecommendations.value;
            final selected = raw.split(',').where((s) => s.isNotEmpty).toSet();
            final enabled = ListenBrainzState.instance.savedTokenValid.value;
            return Column(
              children: [
                for (final src in RecommendationSource.all)
                  CheckboxListTile(
                    dense: true,
                    contentPadding: EdgeInsets.zero,
                    controlAffinity: ListTileControlAffinity.leading,
                    title: Text(src.displayName, style: textTheme.bodyMedium),
                    value: selected.contains(src.key),
                    enabled: enabled,
                    onChanged: enabled
                        ? (checked) {
                            final updated = Set<String>.from(selected);
                            if (checked == true) {
                              updated.add(src.key);
                            } else {
                              updated.remove(src.key);
                            }
                            SettingsManager.saveUserSetting(
                              SettingsManager.includedRecommendations,
                              'included_recommendations',
                              updated.join(','),
                            );
                            unawaited(_syncRecommendations(updated.join(',')));
                          }
                        : null,
                  ),
              ],
            );
          },
        ),

        SizedBox(height: AppTheme.spaceLG * AppTheme.spaceScale(context)),
        Text(
          'Link your ListenBrainz account to enable scrobbling '
          'and discover new music based on your listening habits.',
          style: textTheme.bodySmall?.copyWith(
            color: colorScheme.onSurfaceVariant,
          ),
        ),
      ],
    );
  }
}
