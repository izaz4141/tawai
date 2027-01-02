import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';

import 'package:nadeko_ui/nadeko_ui.dart'
    show AppTheme, AppSnackBar, ListSwitch, SectionHeader, SnackType;
import 'package:tawai/src/bindings/bindings.dart';
import 'package:tawai/utils/bridge_service.dart';
import 'package:tawai/utils/io_service/io_service.dart';

String redactSourceUrl(String url) {
  if (url.startsWith('tawai://')) {
    final body = url.substring('tawai://'.length);
    final hostPort = body.contains('@') ? body.split('@').first : body;
    final sourceId = RegExp(r'source_id=([^&]*)').firstMatch(body)?.group(1);
    return hostPort +
        (sourceId == null || sourceId.isEmpty ? '' : '?source_id=$sourceId');
  }
  final at = url.lastIndexOf('@');
  return at >= 0 ? url.substring(at + 1) : url;
}

String _stripScheme(String raw) {
  final t = raw.trim();
  final noScheme = t.replaceAll(
    RegExp(r'^https?://', caseSensitive: false),
    '',
  );
  return noScheme.replaceAll(RegExp(r'/+$'), '');
}

String _schemeOfRaw(String raw) =>
    RegExp(r'^https://', caseSensitive: false).hasMatch(raw.trim())
    ? 'https'
    : 'http';

enum _AccessMode { all, admin, user }

class LibrarySourceFormResult {
  final List<String> urls;
  final String name;
  final String sourceType;
  final String? accessRule;
  final SourceRulesPatchInfo rules;

  const LibrarySourceFormResult({
    required this.urls,
    required this.name,
    required this.sourceType,
    required this.accessRule,
    required this.rules,
  });
}

class LibrarySourceDialog extends StatefulWidget {
  final LibrarySourceInfo? source;

  const LibrarySourceDialog({super.key, this.source});

  bool get isEditing => source != null;

  @override
  State<LibrarySourceDialog> createState() => _LibrarySourceDialogState();
}

class _LibrarySourceDialogState extends State<LibrarySourceDialog> {
  String _sourceType = 'local';
  String _localPath = '';

  late final TextEditingController _urlCtrl;
  late final TextEditingController _usernameCtrl;
  late final TextEditingController _passwordCtrl;
  late final TextEditingController _nameCtrl;
  late final TextEditingController _tawaiServersCtrl;
  late final TextEditingController _tawaiApiKeyCtrl;

  late final ValueNotifier<bool> _recordHistory;
  late final ValueNotifier<bool> _scrobble;
  late final ValueNotifier<bool> _nowPlaying;
  late final ValueNotifier<bool> _readOnly;
  late final ValueNotifier<bool> _propagateDeletes;
  late final ValueNotifier<bool> _autoScan;

  _AccessMode _accessMode = _AccessMode.all;
  final Set<String> _selectedUserIds = {};
  final Set<String> _ruleUserIds = {};
  bool _accessTouched = false;
  List<UserListItem> _users = [];
  bool _usersLoading = false;
  bool _usersLoaded = false;

  List<JellyfinLibraryInfo> _jellyfinLibraries = [];
  Set<String> _selectedLibraryIds = {};
  bool _testing = false;
  String? _testError;
  bool _tawaiSourcesEmpty = false;

  bool get _isEditing => widget.isEditing;

  SourceRulesInfo _defaultRulesFor(String sourceType) {
    return SourceRulesInfo(
      recordHistory: true,
      scrobble: sourceType != 'jellyfin',
      nowPlaying: true,
      readOnly: false,
      propagateDeletes: true,
      autoScan: true,
    );
  }

  void _setRules(SourceRulesInfo rules) {
    _recordHistory.value = rules.recordHistory;
    _scrobble.value = rules.scrobble;
    _nowPlaying.value = rules.nowPlaying;
    _readOnly.value = rules.readOnly;
    _propagateDeletes.value = rules.propagateDeletes;
    _autoScan.value = rules.autoScan;
  }

  @override
  void initState() {
    super.initState();
    final source = widget.source;
    if (source != null) {
      _sourceType = source.sourceType;
      if (source.sourceType == 'local' && source.urls.isNotEmpty) {
        _localPath = source.urls.first;
      }
      final parsed = _parseAccessRule(source.accessRule);
      _accessMode = parsed.mode;
      _selectedUserIds.addAll(parsed.userIds);
      _ruleUserIds.addAll(parsed.userIds);
    }

    _urlCtrl = TextEditingController();
    _usernameCtrl = TextEditingController();
    _passwordCtrl = TextEditingController();
    _nameCtrl = TextEditingController(text: source?.name ?? '');
    _tawaiServersCtrl = TextEditingController();
    _tawaiApiKeyCtrl = TextEditingController();

    final initialRules = source?.rules ?? _defaultRulesFor(_sourceType);
    _recordHistory = ValueNotifier(initialRules.recordHistory);
    _scrobble = ValueNotifier(initialRules.scrobble);
    _nowPlaying = ValueNotifier(initialRules.nowPlaying);
    _readOnly = ValueNotifier(initialRules.readOnly);
    _propagateDeletes = ValueNotifier(initialRules.propagateDeletes);
    _autoScan = ValueNotifier(initialRules.autoScan);

    _urlCtrl.addListener(_onFieldChanged);
    _usernameCtrl.addListener(_onFieldChanged);
    _passwordCtrl.addListener(_onFieldChanged);
    _tawaiServersCtrl.addListener(_onFieldChanged);
    _tawaiApiKeyCtrl.addListener(_onFieldChanged);

    if (_accessMode == _AccessMode.user) {
      unawaited(_loadUsers());
    }
  }

  @override
  void dispose() {
    _urlCtrl.removeListener(_onFieldChanged);
    _usernameCtrl.removeListener(_onFieldChanged);
    _passwordCtrl.removeListener(_onFieldChanged);
    _tawaiServersCtrl.removeListener(_onFieldChanged);
    _tawaiApiKeyCtrl.removeListener(_onFieldChanged);
    _urlCtrl.dispose();
    _usernameCtrl.dispose();
    _passwordCtrl.dispose();
    _nameCtrl.dispose();
    _tawaiServersCtrl.dispose();
    _tawaiApiKeyCtrl.dispose();
    _recordHistory.dispose();
    _scrobble.dispose();
    _nowPlaying.dispose();
    _readOnly.dispose();
    _propagateDeletes.dispose();
    _autoScan.dispose();
    super.dispose();
  }

  void _onFieldChanged() => setState(() {});

  ({_AccessMode mode, List<String> userIds}) _parseAccessRule(String raw) {
    final value = raw.trim();
    if (value.isEmpty || value == 'all') {
      return (mode: _AccessMode.all, userIds: const []);
    }
    if (value == 'role:admin' || value == 'owner') {
      return (mode: _AccessMode.admin, userIds: const []);
    }
    try {
      final decoded = jsonDecode(value);
      if (decoded is List) {
        final ids = <String>[];
        final seen = <String>{};
        for (final entry in decoded) {
          if (entry is String) {
            final id = entry.trim();
            if (id.isNotEmpty && seen.add(id)) {
              ids.add(id);
            }
          }
        }
        if (ids.isNotEmpty) {
          return (mode: _AccessMode.user, userIds: ids);
        }
      }
    } catch (_) {
      // Unsupported rules fall back to the default mode.
    }
    return (mode: _AccessMode.all, userIds: const []);
  }

  String _encodeAccessRule() {
    switch (_accessMode) {
      case _AccessMode.all:
        return 'all';
      case _AccessMode.admin:
        return 'role:admin';
      case _AccessMode.user:
        return jsonEncode(_selectedUserIds.toList());
    }
  }

  SourceRulesPatchInfo _rulesPatch() {
    final initial = widget.source?.rules;
    bool? changed(bool current, bool original) =>
        initial == null || current != original ? current : null;
    return SourceRulesPatchInfo(
      recordHistory: changed(
        _recordHistory.value,
        initial?.recordHistory ?? false,
      ),
      scrobble: changed(_scrobble.value, initial?.scrobble ?? false),
      nowPlaying: changed(_nowPlaying.value, initial?.nowPlaying ?? false),
      readOnly: changed(_readOnly.value, initial?.readOnly ?? false),
      propagateDeletes: changed(
        _propagateDeletes.value,
        initial?.propagateDeletes ?? false,
      ),
      autoScan: changed(_autoScan.value, initial?.autoScan ?? false),
    );
  }

  Future<void> _loadUsers() async {
    if (_usersLoading || _usersLoaded) return;
    setState(() => _usersLoading = true);
    try {
      final users = await BridgeService.instance.listUsers();
      if (!mounted) return;
      setState(() {
        _users = users;
        _usersLoaded = true;
        _usersLoading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _usersLoaded = true;
        _usersLoading = false;
      });
      AppSnackBar.show(
        context,
        'Failed to load users: $e',
        type: SnackType.error,
      );
    }
  }

  String _schemeOf(String raw) => _schemeOfRaw(raw);

  String _tawaiUrl(String raw, String key, String sid) {
    final clean = _stripScheme(raw);
    final sidT = sid.trim();
    final query = sidT.isEmpty
        ? 'scheme=${_schemeOf(raw)}'
        : 'source_id=$sidT&scheme=${_schemeOf(raw)}';
    return 'tawai://$clean@${key.trim()}?$query';
  }

  Future<void> _pickFolder() async {
    final uri = await IOServiceFactory.create().pickDirectory(
      context,
      initialPath: _localPath.isNotEmpty ? _localPath : null,
    );
    if (uri != null) {
      final path = directoryPathFromUri(uri);
      setState(() {
        _localPath = path;
        if (_nameCtrl.text.isEmpty) _nameCtrl.text = path.split('/').last;
      });
    }
  }

  Future<void> _testConnection() async {
    final urls = <String>[];

    if (_sourceType == 'tawai') {
      final servers = _tawaiServersCtrl.text
          .split(',')
          .map((s) => s.trim())
          .where((s) => s.isNotEmpty)
          .toList();
      if (servers.isEmpty) {
        const msg = 'No server address provided';
        setState(() {
          _testing = false;
          _testError = msg;
        });
        AppSnackBar.show(context, msg, type: SnackType.error);
        return;
      }
      if (_tawaiApiKeyCtrl.text.trim().isEmpty) {
        const msg = 'No API key provided';
        setState(() {
          _testing = false;
          _testError = msg;
        });
        AppSnackBar.show(context, msg, type: SnackType.error);
        return;
      }
      for (final server in servers) {
        urls.add(_tawaiUrl(server, _tawaiApiKeyCtrl.text, ''));
      }
    } else {
      final hosts = _urlCtrl.text
          .split(',')
          .map((s) => s.trim())
          .where((s) => s.isNotEmpty)
          .toList();
      if (hosts.isEmpty) {
        const msg = 'No server URL provided';
        setState(() {
          _testing = false;
          _testError = msg;
        });
        AppSnackBar.show(context, msg, type: SnackType.error);
        return;
      }
      for (final host in hosts) {
        final clean = _stripScheme(host);
        urls.add(
          '${_schemeOf(host)}://${_usernameCtrl.text}:${_passwordCtrl.text}@$clean',
        );
      }
    }

    setState(() {
      _testing = true;
      _testError = null;
      _jellyfinLibraries = [];
      _selectedLibraryIds = {};
      _tawaiSourcesEmpty = false;
    });

    try {
      final res = await BridgeService.instance.testSource(_sourceType, urls);
      if (!mounted) return;

      final reachable = res.results.where((r) => r.reachable).toList();
      final failed = res.results.where((r) => !r.reachable).toList();

      setState(() {
        _testing = false;
        if (res.libraries.isNotEmpty) {
          _jellyfinLibraries = res.libraries;
          _selectedLibraryIds = res.libraries.map((l) => l.id).toSet();
        }
      });

      if (_sourceType == 'tawai' &&
          reachable.isNotEmpty &&
          res.libraries.isEmpty) {
        setState(() => _tawaiSourcesEmpty = true);
        AppSnackBar.show(
          context,
          'Connected, but no library sources are accessible with this '
          'API key.',
          type: SnackType.info,
        );
      }

      if (failed.isNotEmpty) {
        final failedLabels = failed.map((r) {
          final label = redactSourceUrl(r.url);
          final detail = r.error;
          return (detail == null || detail.isEmpty)
              ? label
              : '$label — $detail';
        }).toList();
        if (reachable.isEmpty) {
          setState(() {
            _testError = 'All servers unreachable: ${failedLabels.join(', ')}';
          });
          AppSnackBar.show(
            context,
            'Unable to reach any server:\n${failedLabels.join('\n')}',
            type: SnackType.error,
          );
        } else {
          setState(() {
            _testError =
                '${failed.length} of ${urls.length} server(s) unreachable: '
                '${failedLabels.join(', ')}. Reachable servers act as fallbacks.';
          });
          AppSnackBar.show(
            context,
            '${failed.length} of ${urls.length} server(s) unreachable:\n'
            '${failedLabels.join('\n')}\nReachable servers act as fallbacks.',
            type: SnackType.error,
          );
        }
      }
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _testing = false;
        _testError = e.toString();
      });
      AppSnackBar.show(context, e.toString(), type: SnackType.error);
    }
  }

  void _submit() {
    if (_isEditing) {
      if (_accessMode == _AccessMode.user && _selectedUserIds.isEmpty) {
        AppSnackBar.show(
          context,
          'Select at least one user for this access rule',
          type: SnackType.error,
        );
        return;
      }
      final source = widget.source!;
      final result = LibrarySourceFormResult(
        urls: source.urls,
        name: _nameCtrl.text,
        sourceType: source.sourceType,
        accessRule: _accessTouched ? _encodeAccessRule() : null,
        rules: _rulesPatch(),
      );
      if (mounted) Navigator.of(context).pop([result]);
      return;
    }

    if (_sourceType == 'local' && _localPath.isEmpty) return;
    if (_accessMode == _AccessMode.user && _selectedUserIds.isEmpty) {
      AppSnackBar.show(
        context,
        'Select at least one user for this access rule',
        type: SnackType.error,
      );
      return;
    }

    final results = <LibrarySourceFormResult>[];
    final name = _nameCtrl.text;
    final accessRule = _encodeAccessRule();
    final rules = _rulesPatch();

    if (_sourceType == 'local') {
      results.add(
        LibrarySourceFormResult(
          urls: [_localPath],
          name: name.isNotEmpty ? name : _localPath.split('/').last,
          sourceType: _sourceType,
          accessRule: accessRule,
          rules: rules,
        ),
      );
      if (mounted) Navigator.of(context).pop(results);
      return;
    }

    if (_sourceType == 'tawai') {
      final servers = _tawaiServersCtrl.text
          .split(',')
          .map((s) => s.trim())
          .where((s) => s.isNotEmpty)
          .toList();
      if (servers.isEmpty) {
        AppSnackBar.show(
          context,
          'Enter at least one server address',
          type: SnackType.error,
        );
        return;
      }
      final selected = _jellyfinLibraries
          .where((lib) => _selectedLibraryIds.contains(lib.id))
          .toList();
      if (selected.isEmpty) {
        AppSnackBar.show(
          context,
          'Select at least one library source from the test results',
          type: SnackType.error,
        );
        return;
      }
      final hostName = _stripScheme(servers.first).split(':').first;
      for (final lib in selected) {
        final urls = <String>[
          _localPath,
          for (final server in servers)
            _tawaiUrl(server, _tawaiApiKeyCtrl.text, lib.id),
        ];
        final srcName = name.isNotEmpty
            ? '$name - ${lib.name}'
            : '$hostName - ${lib.name}';
        results.add(
          LibrarySourceFormResult(
            urls: urls,
            name: srcName,
            sourceType: _sourceType,
            accessRule: accessRule,
            rules: rules,
          ),
        );
      }
      if (mounted) Navigator.of(context).pop(results);
      return;
    }

    final hosts = _urlCtrl.text
        .split(',')
        .map((s) => s.trim())
        .where((s) => s.isNotEmpty)
        .toList();
    if (hosts.isEmpty) {
      AppSnackBar.show(
        context,
        'Enter at least one server address',
        type: SnackType.error,
      );
      return;
    }
    final baseUrls = [
      for (final host in hosts)
        '${_schemeOf(host)}://${_usernameCtrl.text}:${_passwordCtrl.text}@${_stripScheme(host)}',
    ];
    final defaultName = _stripScheme(hosts.first).split(':').first;

    if (_jellyfinLibraries.isNotEmpty) {
      for (final lib in _jellyfinLibraries) {
        if (!_selectedLibraryIds.contains(lib.id)) continue;
        final urls = [
          for (final baseUrl in baseUrls) '$baseUrl?libraryId=${lib.id}',
        ];
        final srcName = name.isNotEmpty
            ? '$name - ${lib.name}'
            : '$defaultName - ${lib.name}';
        results.add(
          LibrarySourceFormResult(
            urls: urls,
            name: srcName,
            sourceType: _sourceType,
            accessRule: accessRule,
            rules: rules,
          ),
        );
      }
    } else {
      results.add(
        LibrarySourceFormResult(
          urls: baseUrls,
          name: name.isNotEmpty ? name : defaultName,
          sourceType: _sourceType,
          accessRule: accessRule,
          rules: rules,
        ),
      );
    }

    if (mounted) Navigator.of(context).pop(results);
  }

  bool get _fieldsFilled =>
      _urlCtrl.text.trim().isNotEmpty &&
      _usernameCtrl.text.isNotEmpty &&
      _passwordCtrl.text.isNotEmpty;

  bool get _tawaiFieldsFilled =>
      _tawaiServersCtrl.text.trim().isNotEmpty &&
      _tawaiApiKeyCtrl.text.trim().isNotEmpty;

  int _addCount() {
    if (_sourceType == 'local') return 1;
    if (_sourceType == 'tawai' || _jellyfinLibraries.isNotEmpty) {
      return _selectedLibraryIds.length;
    }
    return 1;
  }

  List<({String id, String label})> _userOptions() {
    final options = <({String id, String label})>[];
    final seen = <String>{};
    for (final user in _users) {
      if (user.id.isEmpty || !seen.add(user.id)) continue;
      final label = user.displayName.isNotEmpty
          ? '${user.displayName} (@${user.username})'
          : user.username;
      options.add((id: user.id, label: label.isNotEmpty ? label : user.id));
    }
    for (final selected in _ruleUserIds) {
      if (selected.isNotEmpty && seen.add(selected)) {
        options.add((id: selected, label: selected));
      }
    }
    return options;
  }

  List<Widget> _buildRuleSwitches() {
    final defaults = _defaultRulesFor(_sourceType);
    return [
      ListSwitch(
        title: 'Record listening history',
        subtitle: 'Save plays to listening history.',
        valueListenable: _recordHistory,
        defaultValue: defaults.recordHistory,
      ),
      ListSwitch(
        title: 'Scrobble',
        subtitle: _sourceType == 'jellyfin'
            ? 'Scrobbling is not supported for Jellyfin sources.'
            : 'Submit plays to connected scrobbling services.',
        enabled: _sourceType != 'jellyfin',
        valueListenable: _scrobble,
        defaultValue: defaults.scrobble,
      ),
      ListSwitch(
        title: 'Now Playing',
        subtitle: 'Publish now-playing updates while playing.',
        valueListenable: _nowPlaying,
        defaultValue: defaults.nowPlaying,
      ),
      ListSwitch(
        title: 'Read-only',
        subtitle: 'Block metadata edits, imports, and other library changes.',
        valueListenable: _readOnly,
        defaultValue: defaults.readOnly,
      ),
      ListSwitch(
        title: 'Propagate deletes',
        subtitle: 'Delete from the source when removing library tracks.',
        valueListenable: _propagateDeletes,
        defaultValue: defaults.propagateDeletes,
      ),
      ListSwitch(
        title: 'Auto scan',
        subtitle: 'Include in scheduled library scans.',
        valueListenable: _autoScan,
        defaultValue: defaults.autoScan,
      ),
    ];
  }

  @override
  Widget build(BuildContext context) {
    final textTheme = Theme.of(context).textTheme;
    final colorScheme = Theme.of(context).colorScheme;

    final accessValid =
        _accessMode != _AccessMode.user || _selectedUserIds.isNotEmpty;
    final canSubmit =
        accessValid &&
        (_isEditing
            ? true
            : _sourceType == 'local'
            ? _localPath.isNotEmpty
            : _sourceType == 'tawai'
            ? _localPath.isNotEmpty &&
                  _tawaiFieldsFilled &&
                  _selectedLibraryIds.isNotEmpty
            : _fieldsFilled);

    final canTest = _sourceType == 'tawai' ? _tawaiFieldsFilled : _fieldsFilled;

    return AlertDialog(
      title: Text(_isEditing ? 'Edit Library Source' : 'Add Library Source'),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          crossAxisAlignment: CrossAxisAlignment.start,
          children: [
            if (_isEditing) ...[
              Text('Source', style: textTheme.labelMedium),
              SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
              Text(
                widget.source!.sourceType,
                style: textTheme.bodyMedium?.copyWith(
                  fontWeight: FontWeight.w600,
                ),
              ),
              SizedBox(height: AppTheme.spaceXS * AppTheme.spaceScale(context)),
              Text(
                widget.source!.urls.map(redactSourceUrl).join('\n'),
                style: textTheme.bodySmall?.copyWith(
                  color: colorScheme.onSurfaceVariant,
                ),
              ),
              SizedBox(
                height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
              ),
            ] else ...[
              Text('Source Type', style: textTheme.labelMedium),
              SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
              SegmentedButton<String>(
                segments: const [
                  ButtonSegment(
                    value: 'local',
                    label: Text('Local Folder'),
                    icon: Icon(Icons.folder_outlined),
                  ),
                  ButtonSegment(
                    value: 'jellyfin',
                    label: Text('Jellyfin'),
                    icon: Icon(Icons.dns_outlined),
                  ),
                  ButtonSegment(
                    value: 'tawai',
                    label: Text('Tawai'),
                    icon: Icon(Icons.cloud_outlined),
                  ),
                ],
                selected: {_sourceType},
                onSelectionChanged: (v) => setState(() {
                  _sourceType = v.first;
                  _setRules(_defaultRulesFor(_sourceType));
                  _testError = null;
                  _jellyfinLibraries = [];
                  _selectedLibraryIds = {};
                  _tawaiSourcesEmpty = false;
                }),
              ),
              SizedBox(
                height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
              ),
              if (_sourceType == 'local') ...[
                Row(
                  children: [
                    Expanded(
                      child: Text(
                        _localPath.isEmpty ? 'No folder selected' : _localPath,
                        style: textTheme.bodySmall,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    SizedBox(
                      width: AppTheme.spaceSM * AppTheme.spaceScale(context),
                    ),
                    OutlinedButton(
                      onPressed: _pickFolder,
                      child: const Text('Browse'),
                    ),
                  ],
                ),
              ] else ...[
                if (_sourceType == 'jellyfin') ...[
                  TextField(
                    controller: _urlCtrl,
                    decoration: const InputDecoration(
                      labelText: 'Server URL',
                      hintText: 'https://jellyfin.local:8096, http://192.168.1.5:8096',
                      helperText:
                          'Multiple server URLs separated by commas. First is '
                          'preferred (e.g. home network), the rest are used as '
                          'fallbacks. Include http:// or https://; plain hosts '
                          'default to http.',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    onChanged: (_) => _testError = null,
                  ),
                  SizedBox(
                    height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                  ),
                  TextField(
                    controller: _usernameCtrl,
                    decoration: const InputDecoration(
                      labelText: 'Username',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    onChanged: (_) => _testError = null,
                  ),
                  SizedBox(
                    height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                  ),
                  TextField(
                    controller: _passwordCtrl,
                    decoration: const InputDecoration(
                      labelText: 'Password',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    obscureText: true,
                    onChanged: (_) => _testError = null,
                  ),
                ] else ...[
                  Row(
                    children: [
                      Expanded(
                        child: Text(
                          _localPath.isEmpty
                              ? 'No backup folder selected'
                              : _localPath,
                          style: textTheme.bodySmall,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      SizedBox(
                        width: AppTheme.spaceSM * AppTheme.spaceScale(context),
                      ),
                      OutlinedButton(
                        onPressed: _pickFolder,
                        child: const Text('Browse'),
                      ),
                    ],
                  ),
                  SizedBox(
                    height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                  ),
                  TextField(
                    controller: _tawaiServersCtrl,
                    decoration: const InputDecoration(
                      labelText: 'Server Addresses',
                      hintText: 'https://ac.ex.com:443, https://ac.ss.com:443, http://127.0.0.1:8181',
                      helperText:
                          'Multiple server URLs separated by commas. First is '
                          'preferred (e.g. home network), the rest are used as '
                          'fallbacks (e.g. remote network). Include http:// or '
                          'https://; plain hosts default to http. Test the '
                          'connection to list the library sources to add.',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    onChanged: (_) => _testError = null,
                  ),
                  SizedBox(
                    height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                  ),
                  TextField(
                    controller: _tawaiApiKeyCtrl,
                    decoration: const InputDecoration(
                      labelText: 'API Key',
                      border: OutlineInputBorder(),
                      isDense: true,
                    ),
                    obscureText: true,
                    onChanged: (_) => _testError = null,
                  ),
                ],
                SizedBox(
                  height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                ),
                SizedBox(
                  width: double.infinity,
                  child: OutlinedButton.icon(
                    onPressed: canTest ? _testConnection : null,
                    icon: _testing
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
                        : const Icon(Icons.wifi_find),
                    label: Text(_testing ? 'Testing...' : 'Test Connection'),
                  ),
                ),
                if (_testError != null) ...[
                  SizedBox(
                    height: AppTheme.spaceSM * AppTheme.spaceScale(context),
                  ),
                  Text(
                    _testError!,
                    style: textTheme.bodySmall?.copyWith(
                      color: colorScheme.error,
                    ),
                  ),
                ],
                if (_sourceType == 'tawai' && _tawaiSourcesEmpty) ...[
                  SizedBox(
                    height: AppTheme.spaceSM * AppTheme.spaceScale(context),
                  ),
                  Text(
                    'Connected, but no library sources are accessible with this '
                    'API key on the selected server.',
                    style: textTheme.bodySmall?.copyWith(
                      color: colorScheme.onSurfaceVariant,
                    ),
                  ),
                ],
                if (_jellyfinLibraries.isNotEmpty) ...[
                  SizedBox(
                    height: AppTheme.spaceMD * AppTheme.spaceScale(context),
                  ),
                  Text(
                    _sourceType == 'tawai'
                        ? 'Library Sources'
                        : 'Music Libraries',
                    style: textTheme.labelMedium,
                  ),
                  SizedBox(
                    height: AppTheme.spaceXS * AppTheme.spaceScale(context),
                  ),
                  ..._jellyfinLibraries.map(
                    (lib) => CheckboxListTile(
                      dense: true,
                      contentPadding: EdgeInsets.zero,
                      controlAffinity: ListTileControlAffinity.leading,
                      title: Text(
                        lib.name.isNotEmpty ? lib.name : lib.id,
                        style: textTheme.bodySmall,
                      ),
                      value: _selectedLibraryIds.contains(lib.id),
                      onChanged: (checked) {
                        setState(() {
                          if (checked == true) {
                            _selectedLibraryIds.add(lib.id);
                          } else {
                            _selectedLibraryIds.remove(lib.id);
                          }
                        });
                      },
                    ),
                  ),
                ],
              ],
              SizedBox(
                height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
              ),
            ],
            TextField(
              controller: _nameCtrl,
              decoration: const InputDecoration(
                labelText: 'Source Name',
                hintText: 'My Music',
                border: OutlineInputBorder(),
                isDense: true,
              ),
            ),
            SizedBox(
              height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
            ),
            Text('Access', style: textTheme.labelMedium),
            SizedBox(height: AppTheme.spaceSM * AppTheme.spaceScale(context)),
            SegmentedButton<_AccessMode>(
              segments: const [
                ButtonSegment(value: _AccessMode.all, label: Text('All')),
                ButtonSegment(
                  value: _AccessMode.admin,
                  label: Text('Admin only'),
                ),
                ButtonSegment(
                  value: _AccessMode.user,
                  label: Text('Specific users'),
                ),
              ],
              selected: {_accessMode},
              onSelectionChanged: (v) {
                final mode = v.first;
                setState(() {
                  _accessMode = mode;
                  _accessTouched = true;
                });
                if (mode == _AccessMode.user) {
                  unawaited(_loadUsers());
                }
              },
            ),
            if (_accessMode == _AccessMode.user) ...[
              SizedBox(
                height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
              ),
              if (_usersLoading)
                Row(
                  children: [
                    const SizedBox(
                      width: 16,
                      height: 16,
                      child: CircularProgressIndicator(strokeWidth: 2),
                    ),
                    SizedBox(
                      width: AppTheme.spaceSM * AppTheme.spaceScale(context),
                    ),
                    Text('Loading users...', style: textTheme.bodySmall),
                  ],
                )
              else
                Wrap(
                  spacing: 8,
                  runSpacing: 4,
                  children: [
                    for (final option in _userOptions())
                      FilterChip(
                        label: Text(option.label),
                        selected: _selectedUserIds.contains(option.id),
                        onSelected: (selected) {
                          setState(() {
                            _accessTouched = true;
                            if (selected) {
                              _selectedUserIds.add(option.id);
                            } else {
                              _selectedUserIds.remove(option.id);
                            }
                          });
                        },
                      ),
                  ],
                ),
              if (_usersLoaded && _users.isEmpty && _ruleUserIds.isEmpty)
                Padding(
                  padding: EdgeInsets.only(
                    top: AppTheme.spaceXS * AppTheme.spaceScale(context),
                  ),
                  child: Text(
                    'No users available.',
                    style: textTheme.bodySmall?.copyWith(
                      color: colorScheme.onSurfaceVariant,
                    ),
                  ),
                ),
            ],
            SizedBox(
              height: AppTheme.spaceSM * 2 * AppTheme.spaceScale(context),
            ),
            SectionHeader(
              title: 'Rules',
              leading: const Icon(Icons.tune),
              collapsible: true,
              initiallyExpanded: false,
              children: _buildRuleSwitches(),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: const Text('Cancel'),
        ),
        FilledButton(
          onPressed: canSubmit ? _submit : null,
          child: Text(
            _isEditing
                ? 'Save'
                : 'Add${_addCount() > 1 ? ' (${_addCount()})' : ''}',
          ),
        ),
      ],
    );
  }
}
