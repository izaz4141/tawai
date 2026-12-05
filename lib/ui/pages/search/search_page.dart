import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:tawai/src/bindings/bindings.dart';
import 'package:tawai/ui/theme/app_theme.dart';
import 'package:tawai/ui/widgets/app_snackbar.dart';
import 'package:tawai/utils/bridge_service.dart';
import 'package:tawai/utils/settings.dart';
import 'package:tawai/ui/widgets/app_shell.dart';
import 'package:tawai/ui/widgets/components/empty_state.dart';
import 'package:tawai/ui/widgets/mini_player.dart';
import 'package:tawai/ui/pages/search/search_types.dart';
import 'package:tawai/ui/pages/search/widgets/search_bar.dart' as search;
import 'package:tawai/ui/pages/search/widgets/search_result_tile.dart';
import 'package:tawai/ui/pages/search/widgets/enhanced_search_view.dart';
import 'package:tawai/ui/pages/search/modals/search_settings_sheet.dart';
import 'package:tawai/ui/pages/search/modals/downloads_sheet.dart';
import 'package:tawai/ui/pages/search/modals/nadekodon_format_picker.dart';
import 'package:tawai/ui/pages/search/utils/helper.dart';

String _sanitizeFilename(String name) =>
    name.replaceAll(RegExp(r'[\\/:*?"<>|]'), '_').trim();

class SearchPage extends StatefulWidget {
  const SearchPage({super.key});

  @override
  State<SearchPage> createState() => _SearchPageState();
}

class _SearchPageState extends State<SearchPage> {
  final _controller = TextEditingController();
  int _activeCount = 0;
  Timer? _badgeTimer;
  bool _autoDownloadEnabled = false;
  bool _enhancedSearch = true;
  final _loadingUrls = <String>{};
  late String _downloadSource;
  late SearchMode _searchMode;

  String _loadingKey(SearchResultItem entry) {
    if (entry.sourceType == 'slskd') {
      return '${entry.username}:${entry.filename}';
    }
    return entry.webpageUrl ?? entry.filename;
  }

  List<SearchResultItem> _results = [];
  bool _searching = false;
  bool _autoDownloading = false;

  List<RecordingInfo> _recordings = [];
  bool _searchingEnhanced = false;

  @override
  void initState() {
    super.initState();
    _downloadSource = SettingsManager.defaultDownloadSource.value;
    _searchMode = _enhancedSearch ? SearchMode.enhanced : SearchMode.standard;
    _pollBadge();
    _badgeTimer = Timer.periodic(
      const Duration(seconds: 30),
      (_) => _pollBadge(),
    );
  }

  @override
  void dispose() {
    _badgeTimer?.cancel();
    _controller.dispose();
    super.dispose();
  }

  Future<void> _pollBadge() async {
    final downloads = await BridgeService.instance.listDownloads();
    if (mounted) {
      setState(() {
        _activeCount = downloads
            .where((d) => d.state == 'active' || d.state == 'downloading')
            .length;
      });
    }
  }

  Future<void> _search() async {
    final query = _controller.text.trim();
    if (query.isEmpty) return;

    if (_searchMode == SearchMode.enhanced) {
      setState(() {
        _searchingEnhanced = true;
        _recordings = [];
        _results = [];
      });
      final recordings = await BridgeService.instance.searchMusicBrainz(query);
      if (mounted) {
        setState(() {
          _recordings = recordings;
          _searchingEnhanced = false;
        });
      }
    } else {
      setState(() => _searching = true);
      try {
        final response = await _doSearch(query);
        if (!mounted) return;
        setState(() {
          _results = response.success
              ? response.results.map(SearchResultItem.fromDlSearchItem).toList()
              : [];
          _searching = false;
        });
        if (!response.success) {
          AppSnackBar.show(
            context,
            response.error ?? 'Search failed',
            type: SnackType.error,
          );
        }
      } catch (e) {
        if (!mounted) return;
        setState(() {
          _results = [];
          _searching = false;
        });
        AppSnackBar.show(context, e.toString(), type: SnackType.error);
      }
    }
  }

  Future<DownloadSearchResponse> _doSearch(String query) async {
    if (query.isEmpty) {
      return const DownloadSearchResponse(
        id: '',
        results: [],
        success: true,
        error: null,
      );
    }
    return BridgeService.instance.search(_downloadSource, query);
  }

  Future<void> _autoDownload() async {
    final query = _controller.text.trim();
    if (query.isEmpty) return;

    setState(() => _autoDownloading = true);

    final DownloadSearchResponse response;
    try {
      response = await _doSearch(query);
    } catch (e) {
      if (mounted) {
        setState(() => _autoDownloading = false);
        AppSnackBar.show(context, e.toString(), type: SnackType.error);
      }
      return;
    }

    if (!response.success) {
      if (mounted) {
        setState(() => _autoDownloading = false);
        AppSnackBar.show(
          context,
          response.error ?? 'Search failed',
          type: SnackType.error,
        );
      }
      return;
    }

    final results = response.results
        .map(SearchResultItem.fromDlSearchItem)
        .toList();

    if (results.isEmpty) {
      if (mounted) {
        setState(() => _autoDownloading = false);
        AppSnackBar.show(
          context,
          'No results for "$query"',
          type: SnackType.error,
        );
      }
      return;
    }

    if (_downloadSource == 'slskd') {
      final quality = SettingsManager.desiredAudioQuality.value;
      final best = pickBestMatch(results, quality);

      if (best == null) {
        if (mounted) {
          setState(() => _autoDownloading = false);
          AppSnackBar.show(
            context,
            'No results match quality "$quality" for "$query"',
            type: SnackType.error,
          );
        }
        return;
      }

      final userId = SettingsManager.currentUserId.value ?? '';
      final result = await BridgeService.instance.create(
        'slskd',
        best.filename,
        SettingsManager.downloadFolder.value,
        userId,
        extra: '{"username": "${best.username}"}',
      );

      if (mounted) {
        setState(() => _autoDownloading = false);
        if (result.success) {
          AppSnackBar.show(
            context,
            'Auto-downloading: ${best.filename.split(RegExp(r'[/\\]')).last}',
            type: SnackType.success,
          );
        } else {
          AppSnackBar.show(
            context,
            result.error ?? 'Failed to start download',
            type: SnackType.error,
          );
        }
      }
    } else {
      final first = results.firstOrNull;
      if (first == null) {
        if (mounted) {
          setState(() => _autoDownloading = false);
          AppSnackBar.show(
            context,
            'No results for "$query"',
            type: SnackType.error,
          );
        }
        return;
      }
      await _downloadNadekodon(first);
      if (mounted) setState(() => _autoDownloading = false);
    }
  }

  Future<void> _downloadSlskd(SearchResultItem entry) async {
    final userId = SettingsManager.currentUserId.value ?? '';
    final key = _loadingKey(entry);
    setState(() => _loadingUrls.add(key));
    try {
      final result = await BridgeService.instance.create(
        'slskd',
        entry.filename,
        SettingsManager.downloadFolder.value,
        userId,
        extra: '{"username": "${entry.username}"}',
      );
      if (!mounted) return;
      if (result.success) {
        AppSnackBar.show(
          context,
          'Downloading: ${entry.filename.split(RegExp(r'[/\\]')).last}',
          type: SnackType.success,
        );
      } else {
        AppSnackBar.show(
          context,
          result.error ?? 'Failed to start download',
          type: SnackType.error,
        );
      }
    } finally {
      if (mounted) setState(() => _loadingUrls.remove(_loadingKey(entry)));
    }
  }

  Future<void> _downloadNadekodon(SearchResultItem entry) async {
    final key = _loadingKey(entry);
    setState(() => _loadingUrls.add(key));
    try {
      final infoJson = await BridgeService.instance.getInfo(
        'nadekodon',
        entry.webpageUrl ?? entry.filename,
      );
      if (!mounted) return;

      if (infoJson == null) {
        AppSnackBar.show(
          context,
          'Failed to get info for ${entry.title ?? entry.filename}',
          type: SnackType.error,
        );
        return;
      }

      Map<String, dynamic>? format;
      if (_autoDownloadEnabled) {
        final data = jsonDecode(infoJson) as Map<String, dynamic>;
        final items = data['items'] as List<dynamic>;
        final audioFormats = <Map<String, dynamic>>[];
        for (final item in items) {
          final audios = (item['audios'] as List<dynamic>?) ?? [];
          for (final f in audios) {
            final m = f as Map<String, dynamic>;
            if (m['acodec'] != null && m['acodec'] != 'none') {
              audioFormats.add(m);
            }
          }
        }
        final quality = SettingsManager.desiredAudioQuality.value;
        format = pickNadekodonFormat(audioFormats, quality);
        if (format == null && mounted) {
          AppSnackBar.show(
            context,
            'No formats match quality "$quality" for ${entry.title ?? entry.filename}',
            type: SnackType.error,
          );
        }
      } else {
        setState(() => _loadingUrls.remove(_loadingKey(entry)));
        format = await showNadekodonFormatPicker(context, infoJson: infoJson);
        if (!mounted) return;
        if (format == null) return;
      }

      if (format == null) {
        if (mounted) {
          AppSnackBar.show(
            context,
            'No formats available for ${entry.title ?? entry.filename}',
            type: SnackType.error,
          );
        }
        return;
      }

      final userId = SettingsManager.currentUserId.value ?? '';
      final dest =
          '${SettingsManager.downloadFolder.value}/${_sanitizeFilename(entry.title ?? entry.filename)}';
      await BridgeService.instance.create(
        'nadekodon',
        entry.webpageUrl ?? entry.filename,
        dest,
        userId,
        extra: '{"audio_format": ${jsonEncode(format)}}',
      );
      if (mounted) {
        AppSnackBar.show(
          context,
          'Downloading: ${entry.title ?? entry.filename}',
          type: SnackType.success,
        );
      }
    } finally {
      if (mounted) setState(() => _loadingUrls.remove(_loadingKey(entry)));
    }
  }

  void _openSettings() {
    showSearchSettingsSheet(
      context: context,
      downloadSource: _downloadSource,
      autoDownload: _autoDownloadEnabled,
      enhancedSearch: _enhancedSearch,
      onDownloadSourceChanged: (v) {
        setState(() => _downloadSource = v);
        SettingsManager.defaultDownloadSource.value = v;
      },
      onAutoDownloadChanged: (v) => setState(() => _autoDownloadEnabled = v),
      onEnhancedSearchChanged: (v) => setState(() {
        _enhancedSearch = v;
        _searchMode = v ? SearchMode.enhanced : SearchMode.standard;
        _results = [];
        _recordings = [];
      }),
    );
  }

  void _openDownloads() {
    showDownloadsSheet(context);
  }

  @override
  Widget build(BuildContext context) {
    final colors = Theme.of(context).colorScheme;
    final hintText = _downloadSource == 'slskd'
        ? 'Search Soulseek...'
        : 'Search YouTube...';

    return AppShell(
      title: 'Search',
      body: Column(
        children: [
          Padding(
            padding: EdgeInsets.symmetric(
              horizontal: AppTheme.spaceSM,
              vertical: AppTheme.spaceXS,
            ),
            child: Row(
              children: [
                Expanded(
                  child: search.SearchInputBar(
                    controller: _controller,
                    hintText: _searchMode == SearchMode.enhanced
                        ? 'Search MusicBrainz...'
                        : hintText,
                    mode: _searchMode,
                    isSearching: _searchMode == SearchMode.enhanced
                        ? _searchingEnhanced
                        : _searching,
                    showAutoDownload:
                        _autoDownloadEnabled &&
                        _downloadSource == 'slskd' &&
                        _searchMode == SearchMode.standard,
                    isAutoDownloading: _autoDownloading,
                    onSearch: _search,
                    onAutoDownload: () => _autoDownload(),
                  ),
                ),
                _buildDownloadIcon(colors),
                IconButton(
                  icon: const Icon(Icons.settings),
                  tooltip: 'Search settings',
                  onPressed: _openSettings,
                ),
              ],
            ),
          ),
          Expanded(
            child: _searchMode == SearchMode.standard
                ? _buildStandardView()
                : EnhancedSearchView(
                    downloadSource: _downloadSource,
                    recordings: _recordings,
                    searching: _searchingEnhanced,
                    loadingUrls: _loadingUrls,
                    onSearch: _doSearch,
                    onDownload: (entry) {
                      if (entry.sourceType == 'slskd') {
                        _downloadSlskd(entry);
                      } else {
                        _downloadNadekodon(entry);
                      }
                    },
                  ),
          ),
        ],
      ),
    );
  }

  Widget _buildDownloadIcon(ColorScheme colors) {
    return Stack(
      children: [
        IconButton(
          icon: const Icon(Icons.download),
          tooltip: 'Downloads',
          onPressed: _openDownloads,
        ),
        if (_activeCount > 0)
          Positioned(
            right: 6,
            top: 6,
            child: Container(
              padding: EdgeInsets.all(AppTheme.spaceXS / 2),
              decoration: BoxDecoration(
                color: colors.primary,
                shape: BoxShape.circle,
              ),
              constraints: BoxConstraints(
                minWidth: AppTheme.iconSM,
                minHeight: AppTheme.iconSM,
              ),
              child: Text(
                '$_activeCount',
                style: TextStyle(
                  color: colors.onPrimary,
                  fontSize: AppTheme.textXS,
                  fontWeight: FontWeight.bold,
                ),
                textAlign: TextAlign.center,
              ),
            ),
          ),
      ],
    );
  }

  Widget _buildStandardView() {
    return _searching
        ? const Center(child: CircularProgressIndicator())
        : _buildResultList(_results);
  }

  Widget _buildResultList(List<SearchResultItem> entries) {
    if (entries.isEmpty) {
      return const EmptyState(
        icon: Icons.search_off,
        message: 'No results. Try searching above.',
      );
    }
    return ListView.builder(
      itemCount: entries.length + 1,
      itemBuilder: (context, index) {
        if (index == entries.length) return const MiniPlayerSpacer();
        final entry = entries[index];
        return SearchResultTile(
          entry: entry,
          loadingUrls: _loadingUrls,
          onDownload: () {
            if (entry.sourceType == 'slskd') {
              _downloadSlskd(entry);
            } else {
              _downloadNadekodon(entry);
            }
          },
        );
      },
    );
  }
}
