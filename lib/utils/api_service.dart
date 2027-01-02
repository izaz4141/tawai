import 'dart:async';
import 'dart:convert';

import 'package:http/http.dart' as http;
import 'package:flutter/foundation.dart';

import 'package:tawai/src/bindings/bindings.dart';

import 'package:tawai/utils/io_service/io_service.dart';

import 'package:tawai/utils/bindings_json.dart';
import 'package:tawai/utils/helper.dart';
import 'package:tawai/utils/settings.dart';
import 'package:nadeko_ui/nadeko_ui.dart' show LogLevel, log;
import 'package:tawai/utils/system_service.dart';
import 'package:tawai/models/fs.dart';
import 'package:tawai/models/stream_info.dart';
import 'package:tawai/models/editable_tag_data.dart';
import 'package:tawai/models/user.dart';

class APIService {
  static final APIService _instance = APIService._();
  static APIService get instance => _instance;
  APIService._();

  static final ValueNotifier<bool> isOnline = ValueNotifier(false);
  static final ValueNotifier<String?> serverVersion = ValueNotifier(null);
  static Timer? _timer;
  static Timer? _debounce;

  String _jwt = '';
  String _csrfToken = '';
  String _refreshToken = '';
  DateTime? _accessExpiresAt;
  DateTime? _refreshExpiresAt;
  Timer? _refreshTimer;
  Future<bool>? _refreshing;
  Future<bool>? _loggingIn;
  int _sessionGeneration = 0;
  int _sessionInstall = 0;

  int get sessionInstallVersion => _sessionInstall;

  /// Mirrors the timeout the hub uses for its API-key token exchange: auth
  /// calls must fail fast instead of stalling a logout or an account switch.
  static const Duration _authRequestTimeout = Duration(seconds: 10);

  bool get isAuthenticated => _jwt.isNotEmpty;

  Map<String, String> _authHeaders({Map<String, String>? extra}) {
    final headers = <String, String>{};
    if (kIsWeb) {
      final csrf = IOServiceFactory.create().getCookie('tawai_csrf');
      if (csrf != null && csrf.isNotEmpty) {
        headers['X-CSRF-TOKEN'] = csrf;
      }
    } else {
      final apiKey = SettingsManager.currentUser.value?.apiKey ?? '';
      if (SettingsManager.isRemote && apiKey.isNotEmpty) {
        headers['X-API-Key'] = apiKey;
      } else {
        if (_jwt.isNotEmpty) {
          headers['Cookie'] = 'tawai_jwt=$_jwt';
        }
        if (_csrfToken.isNotEmpty) {
          headers['X-CSRF-TOKEN'] = _csrfToken;
        }
      }
    }
    if (extra != null) headers.addAll(extra);
    return headers;
  }

  String _newId() => DateTime.now().microsecondsSinceEpoch.toString();

  bool _isAuthenticatedRequest(Map<String, String>? headers) {
    if (headers == null) return false;
    if (headers.containsKey('Authorization')) return false;
    return headers.containsKey('Cookie') ||
        headers.containsKey('X-API-Key') ||
        headers.containsKey('X-CSRF-TOKEN');
  }

  Map<String, String>? _withFreshAuth(Map<String, String>? headers) {
    if (headers == null) return null;
    final extra = Map<String, String>.from(headers)
      ..remove('Cookie')
      ..remove('X-CSRF-TOKEN')
      ..remove('X-API-Key');
    return _authHeaders(extra: extra);
  }

  Future<http.Response> _authed(
    Future<http.Response> Function(Map<String, String>? headers) send,
    Map<String, String>? headers,
  ) async {
    final generation = _sessionGeneration;
    final first = await send(headers);
    if (first.statusCode != 401 ||
        !_isAuthenticatedRequest(headers) ||
        generation != _sessionGeneration) {
      return first;
    }
    if (!await _refreshAccessToken()) return first;
    return send(_withFreshAuth(headers));
  }

  Future<http.Response> _get(Uri url, {Map<String, String>? headers}) =>
      _authed((h) => http.get(url, headers: h), headers);

  Future<http.Response> _post(
    Uri url, {
    Map<String, String>? headers,
    Object? body,
  }) => _authed((h) => http.post(url, headers: h, body: body), headers);

  Future<http.Response> _put(
    Uri url, {
    Map<String, String>? headers,
    Object? body,
  }) => _authed((h) => http.put(url, headers: h, body: body), headers);

  Future<http.Response> _delete(
    Uri url, {
    Map<String, String>? headers,
    Object? body,
  }) => _authed((h) => http.delete(url, headers: h, body: body), headers);

  Future<http.Response> _patch(
    Uri url, {
    Map<String, String>? headers,
    Object? body,
  }) => _authed((h) => http.patch(url, headers: h, body: body), headers);

  Future<http.Response> _sendMultipart(
    http.MultipartRequest Function() build,
  ) async {
    final generation = _sessionGeneration;
    final origin = baseUrl;
    final epoch = SettingsManager.sessionEpoch;
    final request = build();
    final authenticated = _isAuthenticatedRequest(request.headers);
    var response = await http.Response.fromStream(await request.send());
    if (response.statusCode == 401 &&
        authenticated &&
        generation == _sessionGeneration &&
        await _refreshAccessToken() &&
        origin == baseUrl &&
        SettingsManager.isCurrentSession(epoch)) {
      response = await http.Response.fromStream(await build().send());
    }
    return response;
  }

  /// Posts to an authentication endpoint with a deadline that also aborts the
  /// underlying request, so a response arriving after the wait cannot apply
  /// session cookies on the web.
  Future<http.Response> _abortablePost(Uri url, Map<String, String> headers) {
    final abort = Completer<void>();
    final request = http.AbortableRequest(
      'POST',
      url,
      abortTrigger: abort.future,
    )..headers.addAll(headers);
    return _readResponse(request).timeout(
      _authRequestTimeout,
      onTimeout: () {
        if (!abort.isCompleted) abort.complete();
        throw TimeoutException('POST $url timed out');
      },
    );
  }

  Future<http.Response> _readResponse(http.BaseRequest request) async {
    final streamed = await request.send();
    return http.Response.fromStream(streamed);
  }

  Future<bool> _refreshAccessToken() {
    return _refreshing ??= _performRefresh()
        .catchError((Object e) {
          log('Token refresh failed: $e', level: LogLevel.error);
          return false;
        })
        .whenComplete(() {
          _refreshing = null;
        });
  }

  Future<bool> _performRefresh() async {
    _refreshTimer?.cancel();
    _refreshTimer = null;
    final generation = _sessionGeneration;
    var unauthorized = false;

    if (kIsWeb || _refreshToken.isNotEmpty) {
      final headers = <String, String>{};
      if (_refreshToken.isNotEmpty) {
        headers['X-Refresh-Token'] = _refreshToken;
      }
      if (kIsWeb) {
        final csrf = IOServiceFactory.create().getCookie('tawai_csrf');
        if (csrf != null && csrf.isNotEmpty) {
          headers['X-CSRF-TOKEN'] = csrf;
        }
      }
      try {
        final response = await _abortablePost(
          Uri.parse('$baseUrl/api/tawai/auth/refresh'),
          headers,
        );
        if (response.statusCode == 200) {
          if (generation != _sessionGeneration) return false;
          final data = jsonDecode(response.body);
          if (data is Map<String, dynamic>) {
            final accessToken = data['access_token'] as String? ?? '';
            if (accessToken.isNotEmpty) {
              _applySessionJson(data);
              return true;
            }
          }
        } else if (response.statusCode == 401) {
          unauthorized = true;
        }
      } catch (e) {
        log('Token refresh failed: $e', level: LogLevel.error);
      }
    }

    if (generation != _sessionGeneration) return false;

    if (!kIsWeb) {
      final account = SettingsManager.currentAccount;
      if (account != null) {
        final outcome =
            await SettingsManager.signInStoredAccount(
              account,
              epoch: SettingsManager.sessionEpoch,
            ).timeout(
              _authRequestTimeout,
              onTimeout: () => StoredSignInOutcome.failed,
            );
        if (outcome == StoredSignInOutcome.success) return true;
        if (outcome == StoredSignInOutcome.superseded) return false;
        if (outcome == StoredSignInOutcome.rejected) unauthorized = true;
      }
    }

    if (unauthorized && generation == _sessionGeneration) {
      clearAuth();
      SettingsManager.isLoggedIn.value = false;
    }
    return false;
  }

  void _applySessionJson(Map<String, dynamic> data) {
    final accessToken = data['access_token'] as String? ?? '';
    if (accessToken.isEmpty) return;
    applySession(
      accessToken: accessToken,
      csrfToken: data['csrf_token'] as String? ?? '',
      refreshToken: data['refresh_token'] as String? ?? '',
      expiresIn: (data['expires_in'] as num?)?.toInt() ?? 0,
      refreshExpiresIn: (data['refresh_expires_in'] as num?)?.toInt() ?? 0,
    );
  }

  void _scheduleRefresh() {
    _refreshTimer?.cancel();
    _refreshTimer = null;
    final refreshExpiresAt = _refreshExpiresAt;
    if (refreshExpiresAt != null && !refreshExpiresAt.isAfter(DateTime.now())) {
      return;
    }
    final expiresAt = _accessExpiresAt;
    if (expiresAt == null) return;
    var delay =
        expiresAt.difference(DateTime.now()) - const Duration(seconds: 30);
    if (delay < const Duration(seconds: 5)) {
      delay = const Duration(seconds: 5);
    }
    _refreshTimer = Timer(delay, () {
      _refreshAccessToken();
    });
  }

  Future<void> init() async {
    if (kIsWeb) {
      var success = await login(username: '', password: '');
      if (!success) {
        success = await _refreshAccessToken();
      }
      if (success) {
        SettingsManager.isLoggedIn.value = true;
      }
    }

    SettingsManager.isLoggedIn.addListener(_onLoginStateChanged);

    _onLoginStateChanged();

    SettingsManager.serverHost.addListener(restartPolling);
    SettingsManager.serverPort.addListener(restartPolling);
  }

  String get baseUrl {
    if (kIsWeb) {
      return Uri.base.origin;
    }
    String host = SettingsManager.serverHost.value;
    if (!host.contains('://')) {
      host = 'http://$host';
    }
    final port = SettingsManager.serverPort.value;
    return '$host:$port';
  }

  String wrapImageUrl(String externalUrl) {
    if (externalUrl.isEmpty) return externalUrl;
    if (!kIsWeb) return externalUrl;
    final encoded = Uri.encodeComponent(externalUrl);
    return '$baseUrl/api/tawai/utils/img?url=$encoded';
  }

  Future<Uint8List?> getAlbumCover(String albumId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/albums/$albumId/cover'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200 && response.bodyBytes.isNotEmpty) {
        return response.bodyBytes;
      }
    } catch (e) {
      log('getAlbumCover error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<Uint8List?> getTrackCover(String trackId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/tracks/$trackId/cover'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200 && response.bodyBytes.isNotEmpty) {
        return response.bodyBytes;
      }
    } catch (e) {
      log('getTrackCover error: $e', level: LogLevel.error);
    }
    return null;
  }

  /// Polling only makes sense once a session is usable: the server is remote
  /// and the user is logged in, or the hub is embedded locally (no login).
  bool get _shouldPoll =>
      SettingsManager.isLoggedIn.value || !SettingsManager.isRemote;

  void _startPolling() {
    _timer?.cancel();

    isOnline.value = false;
    serverVersion.value = null;

    _checkStatus();
    _timer = Timer.periodic(const Duration(seconds: 5), (_) => _checkStatus());
  }

  void _stopPolling() {
    _timer?.cancel();
    _timer = null;
    _debounce?.cancel();
    _debounce = null;

    isOnline.value = false;
    serverVersion.value = null;
  }

  void _onLoginStateChanged() {
    if (_shouldPoll) {
      _startPolling();
    } else {
      _stopPolling();
    }
  }

  void restartPolling() {
    _debounce?.cancel();
    _debounce = Timer(const Duration(milliseconds: 200), () {
      _onLoginStateChanged();
    });
  }

  Future<bool> login({
    required String username,
    required String password,
  }) async {
    final pending = _login(username: username, password: password);
    _loggingIn = pending;
    try {
      return await pending;
    } finally {
      if (identical(_loggingIn, pending)) _loggingIn = null;
    }
  }

  Future<bool> _login({
    required String username,
    required String password,
  }) async {
    invalidateSession();
    final transition = SettingsManager.beginSessionTransition();
    try {
      final credentials = base64Encode(utf8.encode('$username:$password'));

      Map<String, String> requestHeaders = {
        'Authorization': 'Basic $credentials',
      };

      if (kIsWeb) {
        final String? csrfToken = IOServiceFactory.create().getCookie(
          'tawai_csrf',
        );
        if (csrfToken != null && csrfToken.isNotEmpty) {
          requestHeaders['X-CSRF-TOKEN'] = csrfToken;
        }
      }

      final response = await _abortablePost(
        Uri.parse('$baseUrl/api/tawai/auth/login'),
        requestHeaders,
      );

      if (!SettingsManager.isCurrentSession(transition)) return false;

      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        if (data is Map<String, dynamic>) {
          _applySessionJson(data);
        }

        if (_jwt.isNotEmpty) {
          final userData = data['user'] as Map<String, dynamic>?;
          if (userData != null) {
            SettingsManager.currentUser.value = User.fromJson(userData);
            SettingsManager.currentUserId.value = userData['id'] ?? '';
          }
          await SettingsManager.saveCurrentUser(
            SettingsManager.currentUserId.value ?? '',
          );
          if (!SettingsManager.isCurrentSession(transition)) return false;
          await SettingsManager.loadFromBackend();
          if (!SettingsManager.isCurrentSession(transition)) return false;
          await SettingsManager.loadAllUserSettings();
          if (!SettingsManager.isCurrentSession(transition)) return false;
          await SettingsManager.attachAutoSave();
          if (!SettingsManager.isCurrentSession(transition)) return false;
          return true;
        }
      } else {
        log(
          'Login failed: ${response.statusCode} ${response.body}',
          level: LogLevel.error,
        );
      }
    } catch (e, stack) {
      log('Login error: $e \n$stack', level: LogLevel.error);
    }

    return false;
  }

  Future<
    ({
      bool success,
      String id,
      String apiKey,
      String username,
      String displayName,
      String role,
    })
  >
  testLogin({
    required String host,
    required int port,
    required String username,
    required String password,
  }) async {
    try {
      final credentials = base64Encode(utf8.encode('$username:$password'));
      final base = host.contains('://') ? host : 'http://$host';
      final response = await _post(
        Uri.parse(
          '${base.replaceFirst(RegExp(r'/+$'), '')}:$port/api/tawai/auth/login?test=true',
        ),
        headers: {'Authorization': 'Basic $credentials'},
      );

      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        final user = data['user'] as Map<String, dynamic>?;
        if (data['access_token'] is String &&
            (data['access_token'] as String).isNotEmpty &&
            user != null) {
          return (
            success: true,
            id: user['id'] as String? ?? '',
            apiKey: user['api_key'] as String? ?? '',
            username: user['username'] as String? ?? username,
            displayName: user['display_name'] as String? ?? '',
            role: user['role'] as String? ?? 'user',
          );
        }
      }
    } catch (e) {
      log('Test login error: $e', level: LogLevel.error);
    }
    return (
      success: false,
      id: '',
      apiKey: '',
      username: username,
      displayName: '',
      role: 'user',
    );
  }

  Future<bool> regenerateApiKey() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/auth/generate-api'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        final newKey = data['api_key'] as String? ?? '';
        final user = SettingsManager.currentUser.value;
        if (user != null && newKey.isNotEmpty) {
          SettingsManager.currentUser.value = User(
            id: user.id,
            username: user.username,
            displayName: user.displayName,
            apiKey: newKey,
            role: user.role,
            createdAt: user.createdAt,
            updatedAt: user.updatedAt,
          );
        }
        await SettingsManager.loadFromBackend();
        return true;
      }
      log(
        'Regen API-Key failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
      return false;
    } catch (e) {
      log("Regen API-Key failed: $e", level: LogLevel.error);
      return false;
    }
  }

  Future<FsListing?> listDirectory(String path) async {
    try {
      final uri = Uri.parse('$baseUrl/api/tawai/system/fs/list')
          .replace(queryParameters: {'path': path});
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        return FsListing.fromJson(
          jsonDecode(response.body) as Map<String, dynamic>,
        );
      }
      log(
        "listDirectory failed: ${response.statusCode} ${response.body}",
        level: LogLevel.error,
      );
    } catch (e) {
      log('listDirectory error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<bool> restartServer() async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/system/restart'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        return true;
      }
      log(
        'Server restart failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
      return false;
    } catch (e) {
      log("Server restart failed: $e", level: LogLevel.error);
      return false;
    }
  }

  Future<void> _checkStatus() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/system/status'),
      );
      if (response.statusCode == 200) {
        isOnline.value = true;
        try {
          final data = jsonDecode(response.body);
          if (data is Map) {
            serverVersion.value = data['version'] as String?;
          }
        } catch (_) {}
      } else {
        isOnline.value = false;
        serverVersion.value = null;
        log(
          "Server status check failed: ${response.statusCode} ${response.body}",
        );
      }
    } catch (e) {
      if (!isOnline.value) {
      } else {
        log("Server status check failed: $e", level: LogLevel.error);
      }
      isOnline.value = false;
      serverVersion.value = null;
    }
  }

  Future<String?> getServerVersion() async {
    await _checkStatus();
    return serverVersion.value;
  }

  Future<Map<String, dynamic>?> getSettings() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/settings/global'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        return jsonDecode(response.body) as Map<String, dynamic>;
      }
    } catch (e) {
      log("Error getting settings: $e", level: LogLevel.error);
    }
    return null;
  }

  Future<bool> saveSettings(Map<String, dynamic> settings) async {
    try {
      final response = await _put(
        Uri.parse('$baseUrl/api/tawai/settings/global'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(settings),
      );
      if (response.statusCode == 200) return true;
      log(
        'Saving settings failed with HTTP ${response.statusCode}: '
        '${response.body}',
        level: LogLevel.error,
      );
      return false;
    } catch (e) {
      log("Error saving settings: $e", level: LogLevel.error);
      return false;
    }
  }

  Future<Map<String, String>> getAllUserSettings() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/settings/user'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final settings = json['settings'] as Map<String, dynamic>;
        return settings.map((k, v) => MapEntry(k, v.toString()));
      }
    } catch (e) {
      log("Error getting all user settings: $e", level: LogLevel.error);
    }
    return {};
  }

  /// Reads a single per-user setting from the per-user endpoint.
  ///
  /// Returns `null` when the setting is not set for the current user or the
  /// request failed. The user is resolved from the request credentials, so
  /// this can never expose another user's setting.
  Future<String?> getUserSetting(String key) async {
    try {
      final response = await _get(
        Uri.parse(
          '$baseUrl/api/tawai/settings/user/${Uri.encodeComponent(key)}',
        ),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        return json['value'] as String? ?? '';
      }
    } catch (e) {
      log("Error getting user setting: $e", level: LogLevel.error);
    }
    return null;
  }

  /// Writes a single per-user setting through the per-user endpoint.
  ///
  /// The server scopes the row to the authenticated user, so this never
  /// touches the global settings.
  Future<bool> setUserSetting(String key, String value) async {
    try {
      final response = await _put(
        Uri.parse(
          '$baseUrl/api/tawai/settings/user/${Uri.encodeComponent(key)}',
        ),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'key': key, 'value': value}),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        return json['success'] as bool? ?? false;
      }
    } catch (e) {
      log("Error saving user setting: $e", level: LogLevel.error);
    }
    return false;
  }

  Future<String?> getCurrentVersion(String app) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/version/current?app=$app'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return data['version'] as String?;
      }
    } catch (e) {
      log("Error getting current version: $e", level: LogLevel.error);
    }
    return null;
  }

  Future<VersionInfo?> getLatestVersion(
    String owner,
    String repo, {
    bool nightly = false,
    bool atomic = true,
  }) async {
    try {
      final response = await _get(
        Uri.parse(
          '$baseUrl/api/tawai/version/latest?owner=$owner&repo=$repo&nightly=$nightly&atomic=$atomic',
        ),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);

        if (data['error'] != Null) {
          final version = VersionInfo.fromJson(data);
          return version;
        }
      }
    } catch (e) {
      log("Error getting latest version: $e", level: LogLevel.error);
    }
    return null;
  }

  Future<String?> compareVersions(List<String> versions) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/version/compare'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'versions': versions}),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return data['latest'] as String?;
      }
    } catch (e) {
      log("Error comparing versions: $e", level: LogLevel.error);
    }
    return null;
  }

  // ---------------------------------------------------------------------------
  // Playback / History
  // ---------------------------------------------------------------------------

  Future<({String filePath, String? error, List<List<String>>? headers})>
  playTrack(String? trackId, {TrackInfo? track, String? bitrate}) async {
    try {
      final body = {
        'id': _newId(),
        'track_id': trackId,
        if (track != null) 'track': track.toJson(),
        if (!kIsWeb) 'accepts_dash': true,
        if (bitrate != null && bitrate.isNotEmpty && bitrate != 'lossless')
          'bitrate': bitrate,
      };
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/playback/play'),
        headers: {..._authHeaders(), 'Content-Type': 'application/json'},
        body: jsonEncode(body),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        var filePath = json['file_path'] as String? ?? '';
        if (filePath.startsWith('/')) {
          filePath = '$baseUrl$filePath';
        }
        final rawHeaders = json['headers'] as List<dynamic>?;
        final headers = rawHeaders
            ?.map((h) => [(h as List<dynamic>)[0] as String, h[1] as String])
            .toList();
        return (filePath: filePath, error: null, headers: headers);
      } else if (response.statusCode == 404) {
        return (filePath: '', error: 'Track not found', headers: null);
      }
    } catch (e) {
      log('playTrack error: $e', level: LogLevel.error);
    }
    return (filePath: '', error: 'Failed to play track', headers: null);
  }

  Future<PreviewTrackResponse> previewTrack(TrackInfo track) async {
    try {
      final body = {'id': _newId(), 'track': track.toJson()};
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/playback/preview'),
        headers: {..._authHeaders(), 'Content-Type': 'application/json'},
        body: jsonEncode(body),
      );
      final json = jsonDecode(response.body) as Map<String, dynamic>;
      final error = json['error'] as String?;
      if (response.statusCode == 200) {
        return PreviewTrackResponse(
          id: json['id'] as String,
          url: json['url'] as String?,
          source: json['source'] as String?,
          error: error,
        );
      } else {
        if (error != null) {
          log(
            "Error fetching preview for track ${track.title}: $error",
            level: LogLevel.error,
          );
        }
        return PreviewTrackResponse(id: '');
      }
    } catch (e) {
      log('previewTrack error: $e', level: LogLevel.error);
      return PreviewTrackResponse(id: '');
    }
  }

  /// Probe the actual stream/file that will play for [trackId]/[track].
  ///
  /// [bitrate] must be the exact value used when the source was resolved so a
  /// transcode probe inspects the same representation the player received.
  /// Never throws: a failed probe returns a result without details.
  Future<StreamProbeResult> probeStream(
    String? trackId, {
    TrackInfo? track,
    String? bitrate,
  }) async {
    try {
      final body = {
        'id': _newId(),
        'track_id': trackId,
        if (track != null) 'track': track.toJson(),
        if (!kIsWeb) 'accepts_dash': true,
        if (bitrate != null && bitrate.isNotEmpty) 'bitrate': bitrate,
      };
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/playback/probe'),
        headers: {..._authHeaders(), 'Content-Type': 'application/json'},
        body: jsonEncode(body),
      );
      final json = jsonDecode(response.body) as Map<String, dynamic>;
      final error = json['error'] as String?;
      final mode = StreamProbeResult.parseMode(json['mode'] as String?);
      final info = json['info'] as Map<String, dynamic>?;
      if (response.statusCode != 200 || info == null) {
        return StreamProbeResult(mode: mode, error: error);
      }
      return StreamProbeResult(
        mode: mode,
        transport: info['transport'] as String?,
        container: info['container'] as String?,
        containerLong: info['container_long'] as String?,
        codec: info['codec'] as String?,
        codecLong: info['codec_long'] as String?,
        bitrateKbps: (info['bitrate_kbps'] as num?)?.toInt(),
        sampleRateHz: (info['sample_rate_hz'] as num?)?.toInt(),
        bitDepth: (info['bit_depth'] as num?)?.toInt(),
        channels: (info['channels'] as num?)?.toInt(),
        durationSecs: (info['duration_secs'] as num?)?.toDouble(),
        sizeBytes: (info['size_bytes'] as num?)?.toInt(),
        error: error,
      );
    } catch (e) {
      log('probeStream error: $e', level: LogLevel.error);
      return const StreamProbeResult(error: 'Failed to inspect stream');
    }
  }

  Future<TrackInfo?> getTrackInfo(String trackId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/tracks/$trackId'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        return TrackInfoJson.fromJson(json);
      }
    } catch (e) {
      log('getTrackInfo error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<bool> reportPlayback({
    required String trackId,
    required String playedAt,
    required String source,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/discovery/lb/report'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'user_id': SettingsManager.currentUserId.value ?? '',
          'track_id': trackId,
          'played_at': playedAt,
          'source': source,
        }),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('reportPlayback error: $e', level: LogLevel.error);
      return false;
    }
  }

  Future<List<PlaybackRecord>> getHistory({int limit = 50}) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/playback/history?limit=$limit'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final records = json['records'] as List<dynamic>;
        return records.map((r) {
          final m = r as Map<String, dynamic>;
          return PlaybackRecord(
            id: m['id'] as String,
            trackId: m['track_id'] as String,
            trackTitle: m['track_title'] as String? ?? '',
            albumTitle: m['album_title'] as String? ?? '',
            artistName: m['artist_name'] as String? ?? '',
            playedAt: m['played_at'] as String? ?? '',
            source: m['source'] as String? ?? '',
            scrobbled: m['scrobbled'] as bool? ?? false,
            durationSecs: (m['duration_secs'] as num?)?.toDouble(),
          );
        }).toList();
      }
    } catch (e) {
      log('getHistory error: $e', level: LogLevel.error);
    }
    return [];
  }

  // ---------------------------------------------------------------------------
  // Library
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> getTracks({String? albumId}) async {
    try {
      final queryParams = <String, String>{};
      if (albumId != null) queryParams['album_id'] = albumId;
      final uri = Uri.parse(
        '$baseUrl/api/tawai/library/tracks',
      ).replace(queryParameters: queryParams.isNotEmpty ? queryParams : null);
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['tracks'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return TrackInfoJson.fromJson(m);
        }).toList();
      }
    } catch (e) {
      log('getTracks error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<AlbumInfo>> getAlbums({String? artistId, String? albumId}) async {
    try {
      final queryParams = <String, String>{};
      if (artistId != null) queryParams['artist_id'] = artistId;
      if (albumId != null) queryParams['album_id'] = albumId;
      final uri = Uri.parse(
        '$baseUrl/api/tawai/library/albums',
      ).replace(queryParameters: queryParams.isNotEmpty ? queryParams : null);
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['albums'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return AlbumInfo(
            id: m['id'] as String,
            title: m['title'] as String,
            sortName: m['sort_name'] as String?,
            artistsString: m['artists_string'] as String? ?? '',
            artists: [],
            releaseDate: m['release_date'] as String?,
            trackCount: (m['track_count'] as num?)?.toInt() ?? 0,
            disambiguation: m['disambiguation'] as String?,
            releaseMbid: m['release_mbid'] as String?,
            releaseGroupMbid: m['release_group_mbid'] as String?,
            releaseArtistMbid: m['release_artist_mbid'] as String?,
            releaseCountry: m['release_country'] as String?,
            releaseType: m['release_type'] as String?,
            recordLabel: m['record_label'] as String?,
            media: m['media'] as String?,
            originalDate: m['original_date'] as String?,
            totalTracks: (m['total_tracks'] as num?)?.toInt() ?? 0,
            totalDiscs: (m['total_discs'] as num?)?.toInt() ?? 0,
          );
        }).toList();
      }
    } catch (e) {
      log('getAlbums error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<ArtistInfo>> getArtists() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/artists'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['artists'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return ArtistInfo(
            id: m['id'] as String,
            name: m['name'] as String,
            sortName: m['sort_name'] as String?,
            mbid: m['mbid'] as String?,
            thumbnailUrl: m['thumbnail_url'] as String?,
            albumCount: (m['album_count'] as num?)?.toInt() ?? 0,
            trackCount: (m['track_count'] as num?)?.toInt() ?? 0,
          );
        }).toList();
      }
    } catch (e) {
      log('getArtists error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<PlaylistInfo>> getPlaylists() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/playlists'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['playlists'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return PlaylistInfo(
            id: m['id'] as String,
            name: m['name'] as String,
            description: m['description'] as String?,
            isSmart: m['is_smart'] as bool? ?? false,
            trackCount: (m['track_count'] as num?)?.toInt() ?? 0,
            createdAt: m['created_at'] as String?,
          );
        }).toList();
      }
    } catch (e) {
      log('getPlaylists error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<String> createPlaylist(String name) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/playlists'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'user_id': SettingsManager.currentUserId.value ?? '',
          'name': name,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return data['playlist_id'] as String;
      }
    } catch (e) {
      log('createPlaylist error: $e', level: LogLevel.error);
    }
    return '';
  }

  Future<bool> deletePlaylist(String playlistId) async {
    try {
      final response = await _delete(
        Uri.parse('$baseUrl/api/tawai/library/playlists/$playlistId'),
        headers: _authHeaders(),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('deletePlaylist error: $e', level: LogLevel.error);
      return false;
    }
  }

  Future<({bool success, String? error})> deleteTrack(String trackId) async {
    try {
      final response = await _delete(
        Uri.parse('$baseUrl/api/tawai/library/tracks/$trackId'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        return (success: true, error: null);
      }
      String? error;
      try {
        final data = jsonDecode(response.body);
        error = data is Map<String, dynamic> ? data['error'] as String? : null;
      } catch (_) {}
      return (success: false, error: error);
    } catch (e) {
      log('deleteTrack error: $e', level: LogLevel.error);
      return (success: false, error: e.toString());
    }
  }

  // ---------------------------------------------------------------------------
  // Playlist tracks
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> getPlaylistTracks(String playlistId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/playlists/$playlistId/tracks'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['tracks'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return TrackInfoJson.fromJson(m);
        }).toList();
      }
    } catch (e) {
      log('getPlaylistTracks error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<bool> addTrackToPlaylist(String playlistId, String trackId) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/playlists/$playlistId/tracks'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'playlist_id': playlistId,
          'track_id': trackId,
        }),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('addTrackToPlaylist error: $e', level: LogLevel.error);
      return false;
    }
  }

  Future<bool> removeTrackFromPlaylist(
    String playlistId,
    String trackId,
  ) async {
    try {
      final response = await _delete(
        Uri.parse(
          '$baseUrl/api/tawai/library/playlists/$playlistId/tracks/$trackId',
        ),
        headers: _authHeaders(),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('removeTrackFromPlaylist error: $e', level: LogLevel.error);
      return false;
    }
  }

  Future<bool> reorderPlaylistTracks(
    String playlistId,
    List<String> trackIds,
  ) async {
    try {
      final response = await _put(
        Uri.parse(
          '$baseUrl/api/tawai/library/playlists/$playlistId/tracks/reorder',
        ),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'playlist_id': playlistId,
          'track_ids': trackIds,
        }),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('reorderPlaylistTracks error: $e', level: LogLevel.error);
      return false;
    }
  }

  // ---------------------------------------------------------------------------
  // Downloads (unified)
  // ---------------------------------------------------------------------------

  Future<List<DownloadRecord>> listDownloads({String? source}) async {
    try {
      final queryParams = <String, String>{};
      if (source != null) queryParams['source'] = source;
      final uri = Uri.parse(
        '$baseUrl/api/tawai/download/list',
      ).replace(queryParameters: queryParams.isNotEmpty ? queryParams : null);
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['downloads'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return DownloadRecord(
            id: m['id'] as String? ?? '',
            source: m['source'] as String? ?? '',
            sourceId: m['source_id'] as String? ?? '',
            url: m['url'] as String? ?? '',
            destPath: m['dest_path'] as String? ?? '',
            filename: m['filename'] as String? ?? '',
            totalSize: (m['total_size'] as num?)?.toInt() ?? 0,
            downloaded: (m['downloaded'] as num?)?.toInt() ?? 0,
            state: m['state'] as String? ?? '',
            error: m['error'] as String? ?? '',
            addedAt: m['added_at'] as String? ?? '',
            updatedAt: m['updated_at'] as String? ?? '',
          );
        }).toList();
      }
    } catch (e) {
      log('listDownloads error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<DownloadRecord>> pollDownloads() async {
    try {
      final id = _newId();
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/poll'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': id,
          'user_id': SettingsManager.currentUserId.value ?? '',
        }),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final list = json['downloads'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return DownloadRecord(
            id: m['id'] as String? ?? '',
            source: m['source'] as String? ?? '',
            sourceId: m['source_id'] as String? ?? '',
            url: m['url'] as String? ?? '',
            destPath: m['dest_path'] as String? ?? '',
            filename: m['filename'] as String? ?? '',
            totalSize: (m['total_size'] as num?)?.toInt() ?? 0,
            downloaded: (m['downloaded'] as num?)?.toInt() ?? 0,
            state: m['state'] as String? ?? '',
            error: m['error'] as String? ?? '',
            addedAt: m['added_at'] as String? ?? '',
            updatedAt: m['updated_at'] as String? ?? '',
          );
        }).toList();
      }
    } catch (e) {
      log('pollDownloads error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<DownloadSearchResponse> search(String sourceType, String query) async {
    final id = _newId();
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/search'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': id, 'source_type': sourceType, 'query': query}),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final resultsList = (json['results'] as List<dynamic>?) ?? [];
        final results = resultsList.map((e) {
          final m = e as Map<String, dynamic>;
          return DlSearchItem(
            filename: m['filename'] as String? ?? '',
            size: Uint64.fromBigInt(BigInt.from(m['size'] as num? ?? 0)),
            sourceType: m['source_type'] as String? ?? '',
            username: m['username'] as String?,
            title: m['title'] as String?,
            thumbnail: m['thumbnail'] as String?,
            duration: (m['duration'] as num?)?.toDouble(),
            channel: m['channel'] as String?,
            bitrate: m['bitrate'] as int?,
            extension: m['extension'] as String?,
          );
        }).toList();
        return DownloadSearchResponse(
          id: id,
          results: results,
          success: true,
          error: null,
        );
      }
      final body = jsonDecode(response.body);
      return DownloadSearchResponse(
        id: id,
        results: const <DlSearchItem>[],
        success: false,
        error: body['error'] as String? ?? 'HTTP ${response.statusCode}',
      );
    } catch (e) {
      log('search error: $e', level: LogLevel.error);
      return DownloadSearchResponse(
        id: id,
        results: const <DlSearchItem>[],
        success: false,
        error: e.toString(),
      );
    }
  }

  Future<({bool success, String downloadId, String? error})> create(
    String sourceType,
    String url,
    String dest,
    String userId, {
    String? extra,
  }) async {
    try {
      final body = <String, dynamic>{
        'id': _newId(),
        'source_type': sourceType,
        'url': url,
        'dest': dest,
        'user_id': userId,
      };
      if (extra != null) body['extra'] = extra;
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/create'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body);
        return (
          success: true,
          downloadId: json['download_id'] as String? ?? '',
          error: null,
        );
      }
      return (
        success: false,
        downloadId: '',
        error: 'HTTP ${response.statusCode}',
      );
    } catch (e) {
      log('create error: $e', level: LogLevel.error);
      return (success: false, downloadId: '', error: e.toString());
    }
  }

  Future<({bool success, String? error})> cancel(
    String sourceType,
    String downloadId, {
    String? extra,
  }) async {
    try {
      final body = <String, dynamic>{
        'id': _newId(),
        'source_type': sourceType,
        'download_id': downloadId,
      };
      if (extra != null) body['extra'] = extra;
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/cancel'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      if (response.statusCode == 200) {
        return (success: true, error: null);
      }
      return (success: false, error: 'HTTP ${response.statusCode}');
    } catch (e) {
      log('cancel error: $e', level: LogLevel.error);
      return (success: false, error: e.toString());
    }
  }

  Future<({bool success, String? version, String? error})> testConnection(
    String sourceType, {
    String? url,
    String? token,
    String? username,
    String? password,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/test-connection'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'source_type': sourceType,
          'url': url,
          'token': token,
          'username': username,
          'password': password,
        }),
      );
      final json = jsonDecode(response.body) as Map<String, dynamic>;
      final error = json["error"] as String?;
      if (response.statusCode == 200) {
        return (
          success: json['success'] as bool,
          version: json['version'] as String?,
          error: error,
        );
      }
      return (
        success: false,
        version: null,
        error:
            'HTTP ${response.statusCode} ${error != null ? (": ", error) : ""}',
      );
    } catch (e) {
      log('testConnection error: $e', level: LogLevel.error);
      return (success: false, version: null, error: e.toString());
    }
  }

  Future<String?> getInfo(String sourceType, String url) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/download/get-info'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'source_type': sourceType,
          'url': url,
        }),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        return json['info'] as String?;
      }
      return null;
    } catch (e) {
      log('getInfo error: $e', level: LogLevel.error);
      return null;
    }
  }

  // ---------------------------------------------------------------------------
  // Identify (remote)
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> listUnidentifiedTracks({String? sourceId}) async {
    try {
      final uri = sourceId != null
          ? Uri.parse(
              '$baseUrl/api/tawai/library/identify/unidentified?source_id=${Uri.encodeQueryComponent(sourceId)}',
            )
          : Uri.parse('$baseUrl/api/tawai/library/identify/unidentified');
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final list = body['tracks'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return TrackInfoJson.fromJson(m);
        }).toList();
      }
    } catch (e) {
      log('listUnidentifiedTracks error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<TrackInfo>> listDownloadFolderTracks() async {
    try {
      final uri = Uri.parse(
        '$baseUrl/api/tawai/library/identify/download-folder',
      );
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final list = body['tracks'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return TrackInfoJson.fromJson(m);
        }).toList();
      }
    } catch (e) {
      log('listDownloadFolderTracks error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<List<TrackInfo>> listTracksBySource(String sourceId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/tracks/by-source/$sourceId'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final list = body['tracks'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return TrackInfoJson.fromJson(m);
        }).toList();
      }
    } catch (e) {
      log('listTracksBySource error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<String?> getAlbumMbid(String albumId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/tracks/album-mbid/$albumId'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        return body['mbid'] as String?;
      }
    } catch (e) {
      log('getAlbumMbid error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<List<MatchCandidate>> identifySingleTrack(String trackId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/identify/mb/track/$trackId'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final list = body['candidates'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return MatchCandidate(
            score: (m['score'] as num).toDouble(),
            title: m['title'] as String,
            artist: m['artist'] as String,
            artistId: m['artist_id'] as String?,
            album: m['album'] as String,
            albumId: m['album_id'] as String?,
            recordingId: m['recording_id'] as String?,
            releaseDate: m['release_date'] as String?,
            acoustId: m['acoust_id'] as String?,
          );
        }).toList();
      }
    } catch (e) {
      log('identifySingleTrack error: $e', level: LogLevel.error);
    }
    return [];
  }

  ArtistInfo _parseArtistInfo(Map<String, dynamic> m) => ArtistInfo(
    id: m['id'] as String? ?? '',
    name: m['name'] as String? ?? '',
    sortName: m['sort_name'] as String?,
    mbid: m['mbid'] as String?,
    thumbnailUrl: m['thumbnail_url'] as String?,
    albumCount: (m['album_count'] as num?)?.toInt() ?? 0,
    trackCount: (m['track_count'] as num?)?.toInt() ?? 0,
  );

  List<ArtistInfo> _parseArtistList(dynamic raw) =>
      (raw as List<dynamic>?)
          ?.map((e) => _parseArtistInfo(e as Map<String, dynamic>))
          .toList() ??
      [];

  List<String> _parseStringList(dynamic raw) =>
      (raw as List<dynamic>?)?.map((e) => e as String).toList() ?? [];

  Future<List<RecordingInfo>> searchMusicBrainz(String query) async {
    try {
      final response = await _get(
        Uri.parse(
          '$baseUrl/api/tawai/identify/mb/search?query=${Uri.encodeQueryComponent(query)}',
        ),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final list = body['recordings'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return RecordingInfo(
            id: m['id'] as String,
            title: m['title'] as String,
            score: (m['score'] as num).toDouble(),
            artist: m['artist'] as String,
            artistId: m['artist_id'] as String?,
            artists: _parseArtistList(m['artists']),
            isrcs: _parseStringList(m['isrcs']),
            durationSecs: (m['duration_secs'] as num?)?.toDouble(),
            acoustId: m['acoust_id'] as String?,
            releases: (m['releases'] as List<dynamic>)
                .map(
                  (r) => ReleaseInfo(
                    id: r['id'] as String,
                    title: r['title'] as String,
                    date: r['date'] as String?,
                    country: r['country'] as String?,
                    artist: r['artist'] as String? ?? '',
                    artistId: r['artist_id'] as String?,
                    artists: _parseArtistList(r['artists']),
                    genres: _parseStringList(r['genres']),
                    tracks:
                        (r['tracks'] as List<dynamic>?)
                            ?.map(
                              (t) => ReleaseTrackInfo(
                                id: t['id'] as String,
                                title: t['title'] as String,
                                position: t['position'] as int?,
                                discNumber: (t['disc_number'] as num?)?.toInt(),
                                durationSecs: (t['duration_secs'] as num?)
                                    ?.toDouble(),
                                artists: _parseArtistList(t['artists']),
                                mbidTrack: t['mbid_track'] as String?,
                                isrcs: _parseStringList(t['isrcs']),
                                genres: _parseStringList(t['genres']),
                              ),
                            )
                            .toList() ??
                        [],
                    disambiguation: r['disambiguation'] as String?,
                    totalDiscs: (r['total_discs'] as num?)?.toInt(),
                    totalTracks: (r['total_tracks'] as num?)?.toInt(),
                    releaseGroupMbid: r['release_group_mbid'] as String?,
                    releaseType: r['release_type'] as String?,
                    recordLabel: r['record_label'] as String?,
                    media: r['media'] as String?,
                    script: r['script'] as String?,
                    originalDate: r['original_date'] as String?,
                  ),
                )
                .toList(),
            cover: m['cover'] as String?,
          );
        }).toList();
      }
    } catch (e) {
      log('searchMusicBrainz error: $e', level: LogLevel.error);
    }
    return [];
  }

  Future<GetReleaseTracksResponse> getReleaseTracks(String releaseId) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/identify/mb/release/$releaseId/tracks'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        final tracksList = (json['tracks'] as List<dynamic>).map((e) {
          final m = e as Map<String, dynamic>;
          return ReleaseTrackInfo(
            id: m['id'] as String,
            title: m['title'] as String,
            position: m['position'] as int?,
            discNumber: (m['disc_number'] as num?)?.toInt(),
            durationSecs: (m['duration_secs'] as num?)?.toDouble(),
            artists: _parseArtistList(m['artists']),
            mbidTrack: m['mbid_track'] as String?,
            isrcs: _parseStringList(m['isrcs']),
            genres: _parseStringList(m['genres']),
          );
        }).toList();
        return GetReleaseTracksResponse(
          id: '',
          releaseId: json['release_id'] as String? ?? releaseId,
          releaseTitle: json['release_title'] as String? ?? '',
          releaseDate: json['release_date'] as String?,
          artist: json['artist'] as String? ?? '',
          artistId: json['artist_id'] as String?,
          artists: _parseArtistList(json['artists']),
          genres: _parseStringList(json['genres']),
          disambiguation: json['disambiguation'] as String?,
          tracks: tracksList,
          releaseCountry: json['release_country'] as String?,
          releaseGroupMbid: json['release_group_mbid'] as String?,
          releaseType: json['release_type'] as String?,
          recordLabel: json['record_label'] as String?,
          media: json['media'] as String?,
          script: json['script'] as String?,
          originalDate: json['original_date'] as String?,
          totalTracks: (json['total_tracks'] as num?)?.toInt(),
          totalDiscs: (json['total_discs'] as num?)?.toInt(),
        );
      }
    } catch (e) {
      log('getReleaseTracks error: $e', level: LogLevel.error);
    }
    return GetReleaseTracksResponse(
      id: '',
      releaseId: releaseId,
      releaseTitle: '',
      releaseDate: null,
      artist: '',
      artistId: null,
      artists: [],
      genres: [],
      disambiguation: null,
      tracks: [],
      releaseCountry: null,
      releaseGroupMbid: null,
      releaseType: null,
      recordLabel: null,
      media: null,
      script: null,
      originalDate: null,
      totalTracks: null,
      totalDiscs: null,
    );
  }

  Future<RecordingInfo?> fetchRecording(String mbid) async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/identify/mb/recording/$mbid'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final body = jsonDecode(response.body) as Map<String, dynamic>;
        final recording = body['recording'];
        if (recording == null) return null;
        final json = recording as Map<String, dynamic>;
        return RecordingInfo(
          id: json['id'] as String,
          title: json['title'] as String,
          score: (json['score'] as num?)?.toDouble() ?? 0,
          artist: json['artist'] as String? ?? '',
          artistId: json['artist_id'] as String?,
          artists: _parseArtistList(json['artists']),
          isrcs: _parseStringList(json['isrcs']),
          durationSecs: (json['duration_secs'] as num?)?.toDouble(),
          acoustId: json['acoust_id'] as String?,
          releases:
              (json['releases'] as List<dynamic>?)
                  ?.map(
                    (r) => ReleaseInfo(
                      id: r['id'] as String,
                      title: r['title'] as String,
                      date: r['date'] as String?,
                      country: r['country'] as String?,
                      artist: r['artist'] as String? ?? '',
                      artistId: r['artist_id'] as String?,
                      artists: _parseArtistList(r['artists']),
                      genres: _parseStringList(r['genres']),
                      tracks:
                          (r['tracks'] as List<dynamic>?)
                              ?.map(
                                (t) => ReleaseTrackInfo(
                                  id: t['id'] as String,
                                  title: t['title'] as String,
                                  position: t['position'] as int?,
                                  durationSecs: (t['duration_secs'] as num?)
                                      ?.toDouble(),
                                  artists: _parseArtistList(t['artists']),
                                  mbidTrack: t['mbid_track'] as String?,
                                  isrcs: _parseStringList(t['isrcs']),
                                  genres: _parseStringList(t['genres']),
                                ),
                              )
                              .toList() ??
                          [],
                      disambiguation: r['disambiguation'] as String?,
                      totalDiscs: (r['total_discs'] as num?)?.toInt(),
                      totalTracks: (r['total_tracks'] as num?)?.toInt(),
                      releaseGroupMbid: r['release_group_mbid'] as String?,
                      releaseType: r['release_type'] as String?,
                      recordLabel: r['record_label'] as String?,
                      media: r['media'] as String?,
                      script: r['script'] as String?,
                      originalDate: r['original_date'] as String?,
                    ),
                  )
                  .toList() ??
              [],
          cover: json['cover'] as String?,
        );
      }
    } catch (e) {
      log('fetchRecording error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<({bool success, String? error, String? newFilePath})>
  applyIdentification({
    String? userId,
    required String trackId,
    String? title,
    String? artist,
    String? artistMbid,
    String? albumArtist,
    String? albumArtistMbid,
    List<String>? artists,
    List<String>? albumArtists,
    String? artistSort,
    String? albumArtistSort,
    String? album,
    String? albumMbid,
    String? albumDisambiguation,
    String? releaseDate,
    String? originalDate,
    String? releaseGroupMbid,
    String? releaseCountry,
    List<String>? releaseType,
    String? recordLabel,
    String? media,
    int? trackNum,
    int? discNum,
    int? totalTracks,
    int? totalDiscs,
    String? mbidRecording,
    String? mbidTrack,
    String? isrc,
    String? comment,
    String? copyright,
    String? script,
    List<String>? genres,
    String? lyrics,
    List<int>? coverBytes,
    String? filePath,
    String? targetSourceId,
  }) async {
    try {
      final body = <String, dynamic>{
        'id': _newId(),
        'user_id': userId ?? SettingsManager.currentUserId.value ?? '',
        'track_id': trackId,
      };
      if (title != null) body['title'] = title;
      if (artist != null) body['artist'] = artist;
      if (artistMbid != null) body['artist_mbid'] = artistMbid;
      if (albumArtist != null) body['album_artist'] = albumArtist;
      if (albumArtistMbid != null) body['album_artist_mbid'] = albumArtistMbid;
      if (artists != null) body['artists'] = artists;
      if (albumArtists != null) body['album_artists'] = albumArtists;
      if (artistSort != null) body['artist_sort'] = artistSort;
      if (albumArtistSort != null) body['album_artist_sort'] = albumArtistSort;
      if (album != null) body['album'] = album;
      if (albumMbid != null) body['album_mbid'] = albumMbid;
      if (albumDisambiguation != null) {
        body['album_disambiguation'] = albumDisambiguation;
      }
      if (releaseDate != null) body['release_date'] = releaseDate;
      if (originalDate != null) body['original_date'] = originalDate;
      if (releaseGroupMbid != null) {
        body['release_group_mbid'] = releaseGroupMbid;
      }
      if (releaseCountry != null) body['release_country'] = releaseCountry;
      if (releaseType != null) body['release_type'] = releaseType;
      if (recordLabel != null) body['record_label'] = recordLabel;
      if (media != null) body['media'] = media;
      if (trackNum != null) body['track_num'] = trackNum;
      if (discNum != null) body['disc_num'] = discNum;
      if (totalTracks != null && totalTracks > 0) {
        body['total_tracks'] = totalTracks;
      }
      if (totalDiscs != null && totalDiscs > 0) {
        body['total_discs'] = totalDiscs;
      }
      if (mbidRecording != null) body['mbid_recording'] = mbidRecording;
      if (mbidTrack != null) body['mbid_track'] = mbidTrack;
      if (isrc != null) body['isrc'] = isrc;
      if (comment != null) body['comment'] = comment;
      if (copyright != null) body['copyright'] = copyright;
      if (script != null) body['script'] = script;
      if (genres != null) body['genres'] = genres;
      if (lyrics != null) body['lyrics'] = lyrics;
      if (coverBytes != null) body['cover_bytes'] = base64Encode(coverBytes);
      if (filePath != null) body['file_path'] = filePath;
      if (targetSourceId != null) body['target_source_id'] = targetSourceId;

      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/identify/apply'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body) as Map<String, dynamic>;
        return (
          success: true,
          error: null,
          newFilePath: data['new_file_path'] as String?,
        );
      }
      final data = jsonDecode(response.body);
      return (
        success: false,
        error: data['error'] as String? ?? 'HTTP ${response.statusCode}',
        newFilePath: null,
      );
    } catch (e) {
      log('applyIdentification error: $e', level: LogLevel.error);
      return (success: false, error: e.toString(), newFilePath: null);
    }
  }

  Future<RecordingInfo?> fingerprintTrack(
    String? trackId, {
    String? filePath,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/identify/mb/fingerprint'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'track_id': trackId,
          'file_path': filePath,
        }),
      );
      return _parseFingerprintResponse(response);
    } catch (e) {
      log('fingerprintTrack error: $e', level: LogLevel.error);
    }
    return null;
  }

  RecordingInfo? _parseFingerprintResponse(http.Response response) {
    if (response.statusCode != 200) return null;
    final json = jsonDecode(response.body);
    if (json == null) return null;
    final recording = json['recording'];
    if (recording == null) return null;
    return _parseRecordingInfo(recording as Map<String, dynamic>);
  }

  RecordingInfo _parseRecordingInfo(Map<String, dynamic> json) {
    return RecordingInfo(
      id: json['id'] as String,
      title: json['title'] as String,
      score: (json['score'] as num).toDouble(),
      artist: json['artist'] as String,
      artistId: json['artist_id'] as String?,
      artists: _parseArtistList(json['artists']),
      isrcs: _parseStringList(json['isrcs']),
      durationSecs: (json['duration_secs'] as num?)?.toDouble(),
      acoustId: json['acoust_id'] as String?,
      releases:
          (json['releases'] as List<dynamic>?)
              ?.map(
                (r) => ReleaseInfo(
                  id: r['id'] as String,
                  title: r['title'] as String,
                  date: r['date'] as String?,
                  country: r['country'] as String?,
                  artist: r['artist'] as String? ?? '',
                  artistId: r['artist_id'] as String?,
                  artists: _parseArtistList(r['artists']),
                  genres: _parseStringList(r['genres']),
                  tracks:
                      (r['tracks'] as List<dynamic>?)
                          ?.map(
                            (t) => ReleaseTrackInfo(
                              id: t['id'] as String,
                              title: t['title'] as String,
                              position: t['position'] as int?,
                              durationSecs: (t['duration_secs'] as num?)
                                  ?.toDouble(),
                              artists: _parseArtistList(t['artists']),
                              mbidTrack: t['mbid_track'] as String?,
                              isrcs: _parseStringList(t['isrcs']),
                              genres: _parseStringList(t['genres']),
                            ),
                          )
                          .toList() ??
                      [],
                  disambiguation: r['disambiguation'] as String?,
                  totalDiscs: (r['total_discs'] as num?)?.toInt(),
                  totalTracks: (r['total_tracks'] as num?)?.toInt(),
                  releaseGroupMbid: r['release_group_mbid'] as String?,
                  releaseType: r['release_type'] as String?,
                  recordLabel: r['record_label'] as String?,
                  media: r['media'] as String?,
                  script: r['script'] as String?,
                  originalDate: r['original_date'] as String?,
                ),
              )
              .toList() ??
          [],
      cover: json['cover'] as String?,
    );
  }

  Future<LyricsResult?> fetchLyrics({
    required String title,
    required String artist,
    String? album,
    double? duration,
    bool preferSync = true,
  }) async {
    try {
      final params = <String, String>{
        'title': title,
        'artist': artist,
        'prefer_sync': preferSync.toString(),
      };
      if (album != null) params['album'] = album;
      if (duration != null) params['duration'] = duration.toString();
      final uri = Uri.parse('$baseUrl/api/tawai/library/identify/lyrics')
          .replace(queryParameters: params);
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as Map<String, dynamic>;
        return LyricsResult(
          id: Uint64.fromBigInt(BigInt.from(json['id'] as int)),
          title: json['title'] as String,
          artist: json['artist'] as String,
          album: json['album'] as String,
          duration: (json['duration'] as num).toDouble(),
          instrumental: json['instrumental'] as bool,
          lyrics: json['lyrics'] as String,
          synced: json['synced'] as bool,
        );
      }
    } catch (e) {
      log('fetchLyrics error: $e', level: LogLevel.error);
    }
    return null;
  }

  Future<List<LyricsResult>> searchLyrics({
    required String query,
    bool preferSync = true,
  }) async {
    try {
      final uri = Uri.parse('$baseUrl/api/tawai/library/identify/lyrics/search')
          .replace(
            queryParameters: {
              'query': query,
              'prefer_sync': preferSync.toString(),
            },
          );
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final json = jsonDecode(response.body) as List<dynamic>;
        return json.map((j) {
          final m = j as Map<String, dynamic>;
          return LyricsResult(
            id: Uint64.fromBigInt(BigInt.from(m['id'] as int)),
            title: m['title'] as String,
            artist: m['artist'] as String,
            album: m['album'] as String,
            duration: (m['duration'] as num).toDouble(),
            instrumental: m['instrumental'] as bool,
            lyrics: m['lyrics'] as String,
            synced: m['synced'] as bool,
          );
        }).toList();
      }
    } catch (e) {
      log('searchLyrics error: $e', level: LogLevel.error);
    }
    return [];
  }

  // ---------------------------------------------------------------------------
  // Auth helpers
  // ---------------------------------------------------------------------------

  Future<
    ({
      bool success,
      String userId,
      String username,
      String displayName,
      String role,
      String apiKey,
    })
  >
  updateAccount({
    required String operatorUserId,
    required String operatorPassword,
    required String targetUserId,
    String? newUsername,
    String? newPassword,
    String? newDisplayName,
    String? role,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/account/update'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'operator_user_id': operatorUserId,
          'operator_password': operatorPassword,
          'target_user_id': targetUserId,
          'new_username': newUsername,
          'new_password': newPassword,
          'display_name': newDisplayName,
          'role': role,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        _jwt = data['access_token'] as String? ?? '';
        _csrfToken = data['csrf_token'] as String? ?? '';
        await SettingsManager.loadFromBackend();
        return (
          success: true,
          userId: data['user_id'] as String? ?? '',
          username: data['username'] as String? ?? newUsername ?? '',
          displayName: data['display_name'] as String? ?? '',
          role: data['role'] as String? ?? 'user',
          apiKey: data['api_key'] as String? ?? '',
        );
      }
      log(
        'Update account failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
    } catch (e) {
      log("Update account error: $e", level: LogLevel.error);
    }
    return (
      success: false,
      userId: '',
      username: newUsername ?? '',
      displayName: '',
      role: 'user',
      apiKey: '',
    );
  }

  Future<
    ({
      bool success,
      String userId,
      String username,
      String displayName,
      String role,
      String apiKey,
    })
  >
  createAccount({
    required String adminUsername,
    required String adminPassword,
    required String username,
    required String password,
    String? displayName,
    String? role,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/account/create'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'admin_username': adminUsername,
          'admin_password': adminPassword,
          'username': username,
          'password': password,
          'display_name': displayName,
          'role': role,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return (
          success: data['success'] as bool? ?? true,
          userId: data['user_id'] as String? ?? '',
          username: data['username'] as String? ?? username,
          displayName: data['display_name'] as String? ?? '',
          role: data['role'] as String? ?? 'user',
          apiKey: data['api_key'] as String? ?? '',
        );
      }
      log(
        'Create account failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
    } catch (e) {
      log("Create account error: $e", level: LogLevel.error);
    }
    return (
      success: false,
      userId: '',
      username: username,
      displayName: '',
      role: 'user',
      apiKey: '',
    );
  }

  Future<List<UserListItem>> listUsers() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/account/list'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        final users = data['users'] as List<dynamic>? ?? [];
        return users
            .map(
              (u) => UserListItem(
                id: (u['id'] as String?) ?? '',
                username: (u['username'] as String?) ?? '',
                displayName: (u['display_name'] as String?) ?? '',
                role: (u['role'] as String?) ?? 'user',
                apiKey: (u['api_key'] as String?) ?? '',
              ),
            )
            .toList();
      }
      log(
        'List users failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
    } catch (e) {
      log("List users error: $e", level: LogLevel.error);
    }
    return [];
  }

  Future<({bool success, String username})> deleteUser({
    required String adminUsername,
    required String adminPassword,
    required String targetUsername,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/account/delete'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'admin_username': adminUsername,
          'admin_password': adminPassword,
          'target_username': targetUsername,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return (
          success: data['success'] as bool? ?? true,
          username: data['username'] as String? ?? targetUsername,
        );
      }
      log(
        'Delete account failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
    } catch (e) {
      log("Delete account error: $e", level: LogLevel.error);
    }
    return (success: false, username: targetUsername);
  }

  Future<bool> verifyPassword(String password) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/auth/verify-password'),
        headers: _authHeaders(extra: {'X-Password': password}),
      );
      if (response.statusCode == 200) {
        return true;
      }
      log(
        'Verify password failed: ${response.statusCode} ${response.body}',
        level: LogLevel.error,
      );
    } catch (e) {
      log("Verify password error: $e", level: LogLevel.error);
    }
    return false;
  }

  Future<String?> encrypt(String plainText) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/auth/encrypt'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'plain_key': plainText}),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return data['encrypted_key'] as String?;
      }
    } catch (e) {
      log("Encrypt error: $e", level: LogLevel.error);
    }
    return null;
  }

  Future<String?> decrypt(String encryptedText) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/auth/decrypt'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'encrypted_key': encryptedText}),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return data['decrypted_key'] as String?;
      }
    } catch (e) {
      log("Decrypt error: $e", level: LogLevel.error);
    }
    return null;
  }

  // ---------------------------------------------------------------------------
  // Library Sources (remote)
  // ---------------------------------------------------------------------------

  SourceRulesInfo _sourceRulesFromJson(dynamic raw) {
    final m = raw is Map<String, dynamic> ? raw : const <String, dynamic>{};
    return SourceRulesInfo(
      recordHistory: m['record_history'] as bool? ?? true,
      scrobble: m['scrobble'] as bool? ?? true,
      nowPlaying: m['now_playing'] as bool? ?? true,
      readOnly: m['read_only'] as bool? ?? false,
      propagateDeletes: m['propagate_deletes'] as bool? ?? true,
      autoScan: m['auto_scan'] as bool? ?? true,
    );
  }

  Map<String, dynamic> _sourceRulesPatchToJson(SourceRulesPatchInfo patch) {
    return {
      if (patch.recordHistory != null) 'record_history': patch.recordHistory,
      if (patch.scrobble != null) 'scrobble': patch.scrobble,
      if (patch.nowPlaying != null) 'now_playing': patch.nowPlaying,
      if (patch.readOnly != null) 'read_only': patch.readOnly,
      if (patch.propagateDeletes != null)
        'propagate_deletes': patch.propagateDeletes,
      if (patch.autoScan != null) 'auto_scan': patch.autoScan,
    };
  }

  Future<List<LibrarySourceInfo>> listLibrarySources() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/sources'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        final list = data['sources'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return LibrarySourceInfo(
            id: m['id'] as String,
            sourceType: m['source_type'] as String,
            urls: (m['urls'] as List<dynamic>).cast<String>(),
            name: m['name'] as String,
            lastSyncAt: m['last_sync_at'] as String?,
            ownerId: m['owner_id'] as String,
            accessRule: m['access_rule'] as String,
            rules: _sourceRulesFromJson(m['rules']),
            createdAt: m['created_at'] as String,
            updatedAt: m['updated_at'] as String,
          );
        }).toList();
      }
    } catch (e) {
      log("Error listing library sources: $e", level: LogLevel.error);
    }
    return [];
  }

  Future<List<LibrarySourceInfo>> listEditableSources() async {
    try {
      final response = await _get(
        Uri.parse('$baseUrl/api/tawai/library/sources/editable'),
        headers: _authHeaders(),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        final list = data['sources'] as List<dynamic>;
        return list.map((e) {
          final m = e as Map<String, dynamic>;
          return LibrarySourceInfo(
            id: m['id'] as String,
            sourceType: m['source_type'] as String,
            urls: (m['urls'] as List<dynamic>).cast<String>(),
            name: m['name'] as String,
            lastSyncAt: m['last_sync_at'] as String?,
            ownerId: m['owner_id'] as String,
            accessRule: m['access_rule'] as String,
            rules: _sourceRulesFromJson(m['rules']),
            createdAt: m['created_at'] as String,
            updatedAt: m['updated_at'] as String,
          );
        }).toList();
      }
    } catch (e) {
      log("Error listing editable sources: $e", level: LogLevel.error);
    }
    return [];
  }

  Future<({String sourceId, bool success})> addLibrarySource(
    List<String> urls,
    String name,
    String sourceType, {
    String accessRule = 'all',
    SourceRulesPatchInfo? rules,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/sources'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'user_id': SettingsManager.currentUserId.value ?? '',
          'urls': urls,
          'name': name,
          'source_type': sourceType,
          'access_rule': accessRule,
          if (rules != null) 'rules': _sourceRulesPatchToJson(rules),
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body);
        return (sourceId: data['source_id'] as String, success: true);
      }
      return (sourceId: '', success: false);
    } catch (e) {
      log("Error adding library source: $e", level: LogLevel.error);
      return (sourceId: '', success: false);
    }
  }

  Future<bool> removeLibrarySource(String sourceId) async {
    try {
      final response = await _delete(
        Uri.parse('$baseUrl/api/tawai/library/sources/$sourceId'),
        headers: _authHeaders(),
      );
      return response.statusCode == 200;
    } catch (e) {
      log("Error removing library source: $e", level: LogLevel.error);
      return false;
    }
  }

  Future<bool> updateLibrarySource(
    String sourceId, {
    String? name,
    String? accessRule,
    SourceRulesPatchInfo? rules,
  }) async {
    try {
      final body = <String, dynamic>{};
      if (name != null) body['name'] = name;
      if (accessRule != null) body['access_rule'] = accessRule;
      if (rules != null) body['rules'] = _sourceRulesPatchToJson(rules);
      final response = await _patch(
        Uri.parse('$baseUrl/api/tawai/library/sources/$sourceId'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      return response.statusCode == 200;
    } catch (e) {
      log("Error updating library source: $e", level: LogLevel.error);
      return false;
    }
  }

  Future<
    ({List<JellyfinLibraryInfo> libraries, List<ServerTestResult> results})
  >
  testSource(String sourceType, List<String> urls) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/sources/test'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'source_type': sourceType,
          'urls': urls,
        }),
      );
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      if (response.statusCode != 200) {
        throw Exception(
          data['error'] as String? ?? 'HTTP ${response.statusCode}',
        );
      }
      final libraries = (data['libraries'] as List<dynamic>? ?? []).map((e) {
        final m = e as Map<String, dynamic>;
        return JellyfinLibraryInfo(
          id: m['id'] as String,
          name: m['name'] as String,
        );
      }).toList();
      final results = (data['results'] as List<dynamic>? ?? []).map((e) {
        final m = e as Map<String, dynamic>;
        return ServerTestResult(
          url: m['url'] as String,
          reachable: m['reachable'] as bool? ?? false,
          trackCount: (m['track_count'] as num? ?? 0).toInt(),
          error: m['error'] as String?,
        );
      }).toList();
      return (libraries: libraries, results: results);
    } catch (e) {
      log("Error testing source: $e", level: LogLevel.error);
      rethrow;
    }
  }

  // ---------------------------------------------------------------------------
  // Scan (remote — start ack + status polling)
  // ---------------------------------------------------------------------------

  Future<({bool started, String? error})> scanLibrary({
    required bool force,
  }) async {
    final id = _newId();
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/scan'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': id, 'force': force}),
      );
      if (response.statusCode != 200) {
        return (started: false, error: 'HTTP ${response.statusCode}');
      }
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      return (
        started: data['started'] as bool? ?? false,
        error: data['error'] as String?,
      );
    } catch (e) {
      log("Scan start error: $e", level: LogLevel.error);
      return (started: false, error: 'Request failed');
    }
  }

  // ---------------------------------------------------------------------------
  // Scan status (remote polling)
  // ---------------------------------------------------------------------------

  Future<({bool running, ScanProgressSignal? progress})> getScanStatus() async {
    final id = _newId();
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/scan/status'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': id}),
      );
      if (response.statusCode != 200) return (running: false, progress: null);
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final progress = data['progress'] as Map<String, dynamic>?;
      return (
        running: data['running'] as bool? ?? false,
        progress: progress == null
            ? null
            : ScanProgressSignal(
                id: '',
                currentFile: progress['current_file'] as String? ?? '',
                filesScanned: (progress['files_scanned'] as num?)?.toInt() ?? 0,
                totalFiles: (progress['total_files'] as num?)?.toInt() ?? 0,
                stage: progress['stage'] as String? ?? '',
                complete: progress['complete'] as bool? ?? false,
                tracksFound: (progress['tracks_found'] as num?)?.toInt() ?? 0,
                newTracks: (progress['new_tracks'] as num?)?.toInt() ?? 0,
                duplicates: (progress['duplicates'] as num?)?.toInt() ?? 0,
                deleted: (progress['deleted'] as num?)?.toInt() ?? 0,
                currentSource: progress['current_source'] as String? ?? '',
                error: progress['error'] as String?,
              ),
      );
    } catch (_) {
      return (running: false, progress: null);
    }
  }

  // ---------------------------------------------------------------------------
  // Scan single source (remote SSE)
  // ---------------------------------------------------------------------------

  Future<({bool started, String? error})> scanSource({
    required String sourceId,
    required bool force,
  }) async {
    try {
      final generation = _sessionGeneration;
      final origin = baseUrl;
      final epoch = SettingsManager.sessionEpoch;
      http.Request buildRequest() =>
          http.Request(
              'POST',
              Uri.parse('$baseUrl/api/tawai/library/scan/source'),
            )
            ..headers.addAll(
              _authHeaders(extra: {'Content-Type': 'application/json'}),
            )
            ..body = jsonEncode({
              'id': _newId(),
              'user_id': SettingsManager.currentUserId.value ?? '',
              'source_id': sourceId,
              'force': force,
            });

      var client = http.Client();
      var streamed = await client.send(buildRequest());
      if (streamed.statusCode == 401) {
        final retryable =
            _isAuthenticatedRequest(streamed.request?.headers) &&
            generation == _sessionGeneration;
        client.close();
        if (!retryable ||
            !await _refreshAccessToken() ||
            origin != baseUrl ||
            !SettingsManager.isCurrentSession(epoch)) {
          return (started: false, error: 'HTTP 401');
        }
        client = http.Client();
        streamed = await client.send(buildRequest());
      }
      if (streamed.statusCode != 200) {
        client.close();
        return (started: false, error: 'HTTP ${streamed.statusCode}');
      }

      final completer = Completer<({bool started, String? error})>();
      final buffer = StringBuffer();
      StreamSubscription<String>? subscription;
      subscription = streamed.stream
          .transform(utf8.decoder)
          .listen(
            (chunk) {
              buffer.write(chunk);
              if (!buffer.toString().contains('\n\n')) return;
              String? dataLine;
              for (final line in buffer.toString().split('\n')) {
                if (line.startsWith('data:')) {
                  dataLine = line;
                  break;
                }
              }
              if (dataLine == null) return;
              final data = dataLine
                  .replaceFirst(RegExp(r'^data:\s*'), '')
                  .trim();
              if (data.isEmpty) return;
              final json = jsonDecode(data) as Map<String, dynamic>;
              final complete = json['complete'] as bool? ?? false;
              final error = json['error'] as String?;
              if (complete && error != null) {
                completer.complete((started: false, error: error));
              } else {
                completer.complete((started: true, error: null));
              }
              subscription?.cancel();
              client.close();
            },
            onError: (Object e) {
              if (!completer.isCompleted) {
                completer.complete((started: false, error: 'Stream error'));
              }
            },
          );

      return await completer.future.timeout(
        const Duration(seconds: 60),
        onTimeout: () {
          subscription?.cancel();
          client.close();
          return (started: false, error: 'Timeout');
        },
      );
    } catch (e) {
      log('scanSource error: $e', level: LogLevel.error);
      return (started: false, error: 'Request failed');
    }
  }

  // ---------------------------------------------------------------------------
  // Tag editor (file tags read/write via REST)
  // ---------------------------------------------------------------------------

  /// Maps the JSON body of a tag read (path or bytes) to the bridge response.
  static List<String> _stringList(Object? value) =>
      (value as List<dynamic>?)?.map((e) => e as String).toList() ?? [];

  static ReadFileTagsResponse _readFileTagsFromJson(Map<String, dynamic> data) {
    return ReadFileTagsResponse(
      id: '',
      title: data['title'] as String? ?? '',
      artist: data['artist'] as String? ?? '',
      artists: _stringList(data['artists']),
      album: data['album'] as String? ?? '',
      albumArtist: data['album_artist'] as String? ?? '',
      albumArtists: _stringList(data['album_artists']),
      artistSort: data['artist_sort'] as String? ?? '',
      albumArtistSort: data['album_artist_sort'] as String? ?? '',
      genres: _stringList(data['genres']),
      trackNumber: (data['track_number'] as num?)?.toInt(),
      discNumber: (data['disc_number'] as num?)?.toInt(),
      totalTracks: (data['total_tracks'] as num?)?.toInt(),
      totalDiscs: (data['total_discs'] as num?)?.toInt(),
      releaseDate: data['release_date'] as String?,
      originalDate: data['original_date'] as String?,
      releaseCountry: data['release_country'] as String?,
      releaseType: _stringList(data['release_type']),
      recordLabel: data['record_label'] as String?,
      media: data['media'] as String?,
      script: data['script'] as String?,
      isrc: data['isrc'] as String?,
      mbidRecording: data['mbid_recording'] as String?,
      mbidTrack: data['mbid_track'] as String?,
      mbidArtist: data['mbid_artist'] as String?,
      mbidReleaseArtist: data['mbid_release_artist'] as String?,
      mbidRelease: data['mbid_release'] as String?,
      mbidReleaseGroup: data['mbid_release_group'] as String?,
      comment: data['comment'] as String?,
      copyright: data['copyright'] as String?,
      lyrics: data['lyrics'] as String?,
      trackGain: (data['track_gain'] as num?)?.toDouble(),
      trackPeak: (data['track_peak'] as num?)?.toDouble(),
      encoder: data['encoder'] as String?,
      cover: decodeBytes(data['cover']),
      durationSecs: (data['duration_secs'] as num?)?.toDouble() ?? 0.0,
      error: data['error'] as String?,
    );
  }

  Future<ReadFileTagsResponse?> readFileTags(String path) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/identify/tags/read'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'path': path}),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      return _readFileTagsFromJson(data);
    } catch (e) {
      log('readFileTags error: $e', level: LogLevel.error);
      return null;
    }
  }

  Future<({bool success, String? error})?> writeFileTags({
    required String path,
    required EditableTagData data,
    bool syncDatabase = true,
  }) async {
    try {
      final body = <String, dynamic>{
        'id': _newId(),
        'path': path,
        'sync_database': syncDatabase,
        'title': data.title,
        'artist': data.artist,
        'artists': data.artists,
        'album': data.album,
        'album_artist': data.albumArtist,
        'album_artists': data.albumArtists,
        'genres': data.genres,
        'track_number': data.trackNumber,
        'disc_number': data.discNumber,
        'total_tracks': data.totalTracks,
        'total_discs': data.totalDiscs,
        'release_date': data.releaseDate,
        'original_date': data.originalDate,
        'media': data.media,
        'script': data.script,
        'record_label': data.recordLabel,
        'release_country': data.releaseCountry,
        'release_type': data.releaseType,
        'isrc': data.isrc,
        'mbid_recording': data.mbidRecording,
        'mbid_track': data.mbidTrack,
        'mbid_artist': data.mbidArtist,
        'mbid_release': data.mbidRelease,
        'mbid_release_artist': data.mbidReleaseArtist,
        'mbid_release_group': data.mbidReleaseGroup,
        'artist_sort': data.artistSort,
        'album_artist_sort': data.albumArtistSort,
        'comment': data.comment,
        'copyright': data.copyright,
        'lyrics': data.lyrics,
        'clear_cover': data.clearCover,
      };
      if (data.cover != null) body['cover'] = data.cover;

      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/library/identify/tags/write'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      if (response.statusCode == 200) {
        final responseData = jsonDecode(response.body);
        return (
          success: responseData['success'] as bool? ?? true,
          error: responseData['error'] as String?,
        );
      }
      final errorData = jsonDecode(response.body);
      return (
        success: false,
        error: errorData['error'] as String? ?? 'HTTP ${response.statusCode}',
      );
    } catch (e) {
      log('writeFileTags error: $e', level: LogLevel.error);
      return (success: false, error: e.toString());
    }
  }

  Future<ReadFileTagsResponse?> readFileTagsBytes(
    String filename,
    Uint8List bytes,
  ) async {
    try {
      final response = await _sendMultipart(
        () =>
            http.MultipartRequest(
                'POST',
                Uri.parse(
                  '$baseUrl/api/tawai/library/identify/tags/read-bytes',
                ),
              )
              ..headers.addAll(_authHeaders())
              ..fields['id'] = _newId()
              ..fields['filename'] = filename
              ..files.add(
                http.MultipartFile.fromBytes('file', bytes, filename: filename),
              ),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      return _readFileTagsFromJson(data);
    } catch (e) {
      log('readFileTagsBytes error: $e', level: LogLevel.error);
      return null;
    }
  }

  Future<({bool success, Uint8List? bytes, String? error})?>
  writeFileTagsBytes({
    required String filename,
    required Uint8List bytes,
    required EditableTagData data,
  }) async {
    try {
      // Multi-value fields travel as a single `; `-joined text field; the
      // server splits them back apart.
      http.MultipartRequest buildRequest() {
        final request =
            http.MultipartRequest(
                'POST',
                Uri.parse(
                  '$baseUrl/api/tawai/library/identify/tags/write-bytes',
                ),
              )
              ..headers.addAll(_authHeaders())
              ..fields.addAll({
                'id': _newId(),
                'filename': filename,
                'title': data.title,
                'artist': data.artist,
                'artists': data.artists.join('; '),
                'album': data.album,
                'album_artist': data.albumArtist,
                'album_artists': data.albumArtists.join('; '),
                'genres': data.genres.join('; '),
                'track_number': data.trackNumber.toString(),
                'disc_number': data.discNumber.toString(),
                'total_tracks': data.totalTracks.toString(),
                'total_discs': data.totalDiscs.toString(),
                'release_date': data.releaseDate ?? '',
                'original_date': data.originalDate ?? '',
                'media': data.media,
                'script': data.script,
                'record_label': data.recordLabel,
                'release_country': data.releaseCountry,
                'release_type': data.releaseType.join('; '),
                'isrc': data.isrc,
                'mbid_recording': data.mbidRecording,
                'mbid_track': data.mbidTrack,
                'mbid_artist': data.mbidArtist,
                'mbid_release': data.mbidRelease,
                'mbid_release_artist': data.mbidReleaseArtist,
                'mbid_release_group': data.mbidReleaseGroup,
                'artist_sort': data.artistSort,
                'album_artist_sort': data.albumArtistSort,
                'comment': data.comment ?? '',
                'copyright': data.copyright ?? '',
                'lyrics': data.lyrics ?? '',
                'clear_cover': data.clearCover.toString(),
              })
              ..files.add(
                http.MultipartFile.fromBytes('file', bytes, filename: filename),
              );
        if (data.cover != null) {
          request.files.add(
            http.MultipartFile.fromBytes(
              'cover',
              data.cover!,
              filename: 'cover',
            ),
          );
        }
        return request;
      }

      final response = await _sendMultipart(buildRequest);
      if (response.statusCode == 200) {
        return (success: true, bytes: response.bodyBytes, error: null);
      }
      final errorData = jsonDecode(response.body);
      return (
        success: false,
        bytes: null,
        error: errorData['error'] as String? ?? 'HTTP ${response.statusCode}',
      );
    } catch (e) {
      log('writeFileTagsBytes error: $e', level: LogLevel.error);
      return (success: false, bytes: null, error: e.toString());
    }
  }

  // ---------------------------------------------------------------------------
  // Naming format preview
  // ---------------------------------------------------------------------------

  /// Preview a naming pattern.
  ///
  /// [pattern] is an explicit override. When it is `null` the key is omitted
  /// from the body so the server resolves the global naming pattern from the
  /// live config.
  ///
  /// Returns the rendered name and the pattern that was actually used.
  Future<({String result, String pattern})> formatNamingPreview({
    String? pattern,
    required String title,
    required String artist,
    required String albumArtist,
    required String album,
    String? releaseDate,
    required int trackNumber,
    required int discNumber,
    String? albumDisambiguation,
    int totalDiscs = 0,
    String? trackId,
    String? targetSourceId,
    String? filePath,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/format-naming-preview'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'pattern': ?pattern,
          'title': title,
          'artist': artist,
          'album_artist': albumArtist,
          'album': album,
          'release_date': ?releaseDate,
          'track_number': trackNumber,
          'disc_number': discNumber,
          'album_disambiguation': ?albumDisambiguation,
          'total_discs': totalDiscs,
          'track_id': ?trackId,
          'target_source_id': ?targetSourceId,
          'file_path': ?filePath,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body) as Map<String, dynamic>;
        return (
          result: data['result'] as String? ?? '',
          pattern: data['pattern'] as String? ?? '',
        );
      }
      return (result: '', pattern: '');
    } catch (e) {
      log('formatNamingPreview error: $e', level: LogLevel.error);
      return (result: '', pattern: '');
    }
  }

  // ---------------------------------------------------------------------------
  // Rename
  // ---------------------------------------------------------------------------

  /// Preview a batch rename.
  ///
  /// [pattern] is an explicit override. When it is `null` the key is omitted
  /// from the body so the server resolves the global naming pattern from the
  /// live config.
  Future<BatchRenamePreviewResponse?> batchRenamePreview({
    required List<String> filePaths,
    String? pattern,
    String? sourceId,
  }) async {
    try {
      final body = <String, dynamic>{
        'id': _newId(),
        'file_paths': filePaths,
        'user_id': SettingsManager.currentUserId.value ?? '',
        'pattern': ?pattern,
      };
      if (sourceId != null) body['source_id'] = sourceId;
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/rename-preview'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode(body),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final previews = (data['previews'] as List<dynamic>)
          .map(
            (e) => RenamePreview(
              filePath: e['file_path'] as String,
              expectedPath: e['expected_path'] as String,
              trackId: e['track_id'] as String? ?? '',
            ),
          )
          .toList();
      return BatchRenamePreviewResponse(
        id: '',
        previews: previews,
        pattern: data['pattern'] as String? ?? '',
        error: data['error'] as String?,
      );
    } catch (e) {
      log('batchRenamePreview error: $e', level: LogLevel.error);
      return null;
    }
  }

  /// Apply a batch rename.
  ///
  /// The apply always renames with the global naming pattern from the
  /// server's live config — the body carries no pattern.
  Future<BatchRenameApplyResponse?> batchRenameApply({
    required List<String> filePaths,
    required List<String> trackIds,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/rename-apply'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'file_paths': filePaths,
          'track_ids': trackIds,
          'user_id': SettingsManager.currentUserId.value ?? '',
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final results = (data['results'] as List<dynamic>)
          .map(
            (e) => RenamePreview(
              filePath: e['file_path'] as String,
              expectedPath: e['expected_path'] as String,
              trackId: e['track_id'] as String? ?? '',
            ),
          )
          .toList();
      return BatchRenameApplyResponse(
        id: '',
        results: results,
        error: data['error'] as String?,
      );
    } catch (e) {
      log('batchRenameApply error: $e', level: LogLevel.error);
      return null;
    }
  }

  /// Check which files don't follow the naming convention.
  ///
  /// [pattern] is an explicit override. When it is `null` the key is omitted
  /// from the body so the server resolves the global naming pattern from the
  /// live config.
  Future<CheckNamingConventionResponse?> checkNamingConvention({
    String? sourceId,
    String? pattern,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/check-convention'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'user_id': SettingsManager.currentUserId.value ?? '',
          'pattern': ?pattern,
          'source_id': ?sourceId,
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final violations = (data['violations'] as List<dynamic>)
          .map(
            (e) => NamingViolation(
              filePath: e['file_path'] as String,
              fileName: e['file_name'] as String,
              expectedName: e['expected_name'] as String,
              trackId: e['track_id'] as String,
            ),
          )
          .toList();
      return CheckNamingConventionResponse(
        id: '',
        violations: violations,
        error: data['error'] as String?,
      );
    } catch (e) {
      log('checkNamingConvention error: $e', level: LogLevel.error);
      return null;
    }
  }

  Future<FindMissingMetadataResponse?> findMissingMetadata({
    required bool checkTitle,
    required bool checkArtist,
    required bool checkAlbum,
    required bool checkGenre,
    required bool checkYear,
    required bool checkTrackNumber,
    required bool checkCover,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/missing-metadata'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'check_title': checkTitle,
          'check_artist': checkArtist,
          'check_album': checkAlbum,
          'check_genre': checkGenre,
          'check_year': checkYear,
          'check_track_number': checkTrackNumber,
          'check_cover': checkCover,
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final tracksJson = data['tracks'] as List<dynamic>;
      return FindMissingMetadataResponse(
        id: '',
        tracks: tracksJson
            .map(
              (e) => MissingMetadataEntry(
                trackId: e['track_id'] as String,
                filePath: e['file_path'] as String,
                title: e['title'] as String,
                artist: e['artist'] as String,
                album: e['album'] as String,
                missingFields: (e['missing_fields'] as List<dynamic>)
                    .cast<String>(),
              ),
            )
            .toList(),
        error: data['error'] as String?,
      );
    } catch (e) {
      log('findMissingMetadata error: $e', level: LogLevel.error);
      return null;
    }
  }

  /// Library statistics.
  ///
  /// The conformity figure is always computed against the server's effective
  /// naming pattern, so no pattern is sent from the client.
  Future<GetLibraryStatsResponse?> getLibraryStats() async {
    try {
      final uri = Uri.parse('$baseUrl/api/tawai/tools/stats');
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final statsJson = data['stats'] as Map<String, dynamic>?;
      return GetLibraryStatsResponse(
        id: '',
        stats: statsJson != null ? _parseLibraryStats(statsJson) : null,
        error: data['error'] as String?,
      );
    } catch (e) {
      log('getLibraryStats error: $e', level: LogLevel.error);
      return null;
    }
  }

  LibraryStats _parseLibraryStats(Map<String, dynamic> json) {
    return LibraryStats(
      totalTracks: (json['total_tracks'] as num).toInt(),
      totalAlbums: (json['total_albums'] as num).toInt(),
      totalArtists: (json['total_artists'] as num).toInt(),
      totalDurationSecs: (json['total_duration_secs'] as num).toDouble(),
      averageBitrate: (json['average_bitrate'] as num?)?.toDouble(),
      mostCommonGenre: json['most_common_genre'] as String?,
      genreCount: (json['genre_count'] as num).toInt(),
      formatBreakdown: (json['format_breakdown'] as List<dynamic>)
          .map(
            (e) => FormatEntry(
              format: e['format'] as String,
              count: (e['count'] as num).toInt(),
            ),
          )
          .toList(),
      decadeDistribution: (json['decade_distribution'] as List<dynamic>)
          .map(
            (e) => DecadeEntry(
              decade: e['decade'] as String,
              count: (e['count'] as num).toInt(),
            ),
          )
          .toList(),
      largestAlbumTitle: json['largest_album_title'] as String?,
      largestAlbumTracks: (json['largest_album_tracks'] as num).toInt(),
      mostProlificArtist: json['most_prolific_artist'] as String?,
      mostProlificArtistTracks: (json['most_prolific_artist_tracks'] as num)
          .toInt(),
      namingConformityPct: (json['naming_conformity_pct'] as num?)?.toDouble(),
      totalFileSize: (json['total_file_size'] as num?)?.toInt() ?? 0,
      tracksWithCover: (json['tracks_with_cover'] as num?)?.toInt() ?? 0,
      tracksWithoutCover: (json['tracks_without_cover'] as num?)?.toInt() ?? 0,
      tracksWithLyrics: (json['tracks_with_lyrics'] as num?)?.toInt() ?? 0,
      tracksWithoutLyrics:
          (json['tracks_without_lyrics'] as num?)?.toInt() ?? 0,
      averageTrackDurationSecs:
          (json['average_track_duration_secs'] as num?)?.toDouble() ?? 0,
      shortestTrackTitle: json['shortest_track_title'] as String?,
      shortestTrackDuration: (json['shortest_track_duration'] as num?)
          ?.toDouble(),
      longestTrackTitle: json['longest_track_title'] as String?,
      longestTrackDuration: (json['longest_track_duration'] as num?)
          ?.toDouble(),
      tracksPerAlbumAvg:
          (json['tracks_per_album_avg'] as num?)?.toDouble() ?? 0,
      tracksPerArtistAvg:
          (json['tracks_per_artist_avg'] as num?)?.toDouble() ?? 0,
      tracksWithMbid: (json['tracks_with_mbid'] as num?)?.toInt() ?? 0,
      oldestYear: json['oldest_year'] as String?,
      newestYear: json['newest_year'] as String?,
    );
  }

  // ---------------------------------------------------------------------------
  // Write Track Lyrics
  // ---------------------------------------------------------------------------

  Future<WriteTrackLyricsResponse?> writeTrackLyrics({
    required String trackId,
    required String lyrics,
    required bool synced,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/write-lyrics'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'track_id': trackId,
          'lyrics': lyrics,
          'synced': synced,
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      return WriteTrackLyricsResponse(
        id: '',
        success: data['success'] as bool,
        error: data['error'] as String?,
      );
    } catch (e) {
      log('writeTrackLyrics error: $e', level: LogLevel.error);
      return null;
    }
  }

  // ---------------------------------------------------------------------------
  // Romajize Lyrics
  // ---------------------------------------------------------------------------

  Future<RomajizeLyricsResponse?> romajizeLyrics({
    required String lyrics,
    required bool synced,
    String? lang,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/romajize-lyrics'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'lyrics': lyrics,
          'synced': synced,
          'lang': ?lang,
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      return RomajizeLyricsResponse(
        id: '',
        romajized: data['romajized'] as String,
        synced: data['synced'] as bool,
        error: data['error'] as String?,
      );
    } catch (e) {
      log('romajizeLyrics error: $e', level: LogLevel.error);
      return null;
    }
  }

  // ---------------------------------------------------------------------------
  // Duplicate Finder
  // ---------------------------------------------------------------------------

  Future<FindDuplicatesResponse?> findDuplicates({
    required bool checkFingerprint,
    required bool checkMbid,
    required bool checkFileSizeDuration,
    required bool checkTitleArtist,
    double? minConfidence,
    String? sourceId,
  }) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/tools/find-duplicates'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'check_fingerprint': checkFingerprint,
          'check_mbid': checkMbid,
          'check_file_size_duration': checkFileSizeDuration,
          'check_title_artist': checkTitleArtist,
          'min_confidence': ?minConfidence,
          'source_id': ?sourceId,
        }),
      );
      if (response.statusCode != 200) return null;
      final data = jsonDecode(response.body) as Map<String, dynamic>;
      final groupsJson = data['groups'] as List<dynamic>? ?? [];
      return FindDuplicatesResponse(
        id: '',
        groups: groupsJson
            .map(
              (g) => DuplicateGroup(
                method: g['method'] as String,
                key: g['key'] as String,
                confidence: (g['confidence'] as num).toDouble(),
                tracks: (g['tracks'] as List<dynamic>)
                    .map(
                      (t) => DuplicateTrackEntry(
                        trackId: t['track_id'] as String,
                        title: t['title'] as String,
                        artist: t['artist'] as String,
                        album: t['album'] as String,
                        filePath: t['file_path'] as String,
                        fileSize: t['file_size'] as int?,
                        durationSecs: (t['duration_secs'] as num).toDouble(),
                        mbidRecording: t['mbid_recording'] as String?,
                        hasFingerprint: t['has_fingerprint'] as bool,
                      ),
                    )
                    .toList(),
              ),
            )
            .toList(),
        totalDuplicates: (data['total_duplicates'] as num).toInt(),
        totalGroups: (data['total_groups'] as num).toInt(),
        error: data['error'] as String?,
      );
    } catch (e) {
      log('findDuplicates error: $e', level: LogLevel.error);
      return null;
    }
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Update Now Playing
  // ---------------------------------------------------------------------------

  Future<bool> updateNowPlaying(String trackId) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/discovery/lb/now-playing'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'track_id': trackId}),
      );
      return response.statusCode == 200;
    } catch (e) {
      log('updateNowPlaying error: $e', level: LogLevel.error);
      return false;
    }
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Get Recommendations
  // ---------------------------------------------------------------------------

  Future<
    ({
      List<DiscoveryRecording> recordings,
      String? playlistTitle,
      String? playlistId,
      int? playlistCount,
    })
  >
  getLBRecommendations({
    required String recType,
    int? count,
    int? offset,
    int? index,
  }) async {
    try {
      final isPlaylist = switch (recType) {
        'weekly' || 'daily' || 'weekly-exploration' || 'year' => true,
        _ => false,
      };
      final endpoint = isPlaylist ? '/playlist' : '/recommendations';
      final params = <String, String>{};
      params['rec_type'] = recType;
      if (isPlaylist && index != null) params['index'] = index.toString();
      if (!isPlaylist) {
        if (count != null) params['count'] = count.toString();
        if (offset != null) params['offset'] = offset.toString();
      }
      final uri = Uri.parse('$baseUrl/api/tawai/discovery/lb$endpoint')
          .replace(queryParameters: params);
      final response = await _get(uri, headers: _authHeaders());
      if (response.statusCode == 200) {
        final obj = jsonDecode(response.body) as Map<String, dynamic>;
        final list = obj['recommendations'] as List<dynamic>;
        return (
          recordings: _parseDiscoveryList(list),
          playlistTitle: obj['playlist_title'] as String?,
          playlistId: obj['playlist_id'] as String?,
          playlistCount: obj['playlist_count'] as int?,
        );
      }
    } catch (e) {
      log('getLBRecommendations error: $e', level: LogLevel.error);
    }
    return (
      recordings: <DiscoveryRecording>[],
      playlistTitle: null,
      playlistId: null,
      playlistCount: null,
    );
  }

  List<DiscoveryRecording> _parseDiscoveryList(List<dynamic> list) {
    return list.map((e) {
      final m = e as Map<String, dynamic>;
      return DiscoveryRecording(
        id: m['id'] as String,
        title: m['title'] as String? ?? '',
        artist: m['artist'] as String? ?? '',
        artistId: m['artist_id'] as String?,
        durationSecs: (m['duration_secs'] as num?)?.toDouble(),
        albumTitle: m['album_title'] as String?,
        cover: m['cover'] as String?,
        score: (m['score'] as num?)?.toDouble() ?? 0,
        isOwned: m['is_owned'] as bool? ?? false,
      );
    }).toList();
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Validate Token
  // ---------------------------------------------------------------------------

  Future<({bool valid, String? userName, String message})> validateLBToken(
    String token,
  ) async {
    try {
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/discovery/lb/validate'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({'id': _newId(), 'token': token}),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body) as Map<String, dynamic>;
        return (
          valid: data['valid'] as bool? ?? false,
          userName: data['user_name'] as String?,
          message: data['message'] as String? ?? '',
        );
      }
      String detail = 'HTTP ${response.statusCode}';
      if (response.body.isNotEmpty) {
        try {
          final data = jsonDecode(response.body);
          if (data is Map<String, dynamic>) {
            final msg = data['error'] ?? data['message'];
            if (msg is String && msg.isNotEmpty) detail = msg;
          }
        } catch (_) {}
      }
      return (valid: false, userName: null, message: detail);
    } catch (e) {
      log('validateLBToken error: $e', level: LogLevel.error);
      return (valid: false, userName: null, message: e.toString());
    }
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Sync Recommendation Tracks (consolidated)
  // ---------------------------------------------------------------------------

  Future<
    ({
      bool success,
      List<String> addedSources,
      List<String> removedSources,
      int tracksAdded,
      int tracksRemoved,
      String? error,
    })
  >
  syncRecs({required String includedKeys}) async {
    try {
      final userId = SettingsManager.currentUserId.value ?? '';
      final response = await _post(
        Uri.parse('$baseUrl/api/tawai/discovery/sync-recs'),
        headers: _authHeaders(extra: {'Content-Type': 'application/json'}),
        body: jsonEncode({
          'id': _newId(),
          'user_id': userId,
          'included_keys': includedKeys,
        }),
      );
      if (response.statusCode == 200) {
        final data = jsonDecode(response.body) as Map<String, dynamic>;
        return (
          success: data['success'] as bool,
          addedSources: List<String>.from(data['added_sources'] as List),
          removedSources: List<String>.from(data['removed_sources'] as List),
          tracksAdded: (data['tracks_added'] as num).toInt(),
          tracksRemoved: (data['tracks_removed'] as num).toInt(),
          error: data['error'] as String?,
        );
      }
    } catch (e) {
      log('syncRecs error: $e', level: LogLevel.error);
    }
    return (
      success: false,
      addedSources: <String>[],
      removedSources: <String>[],
      tracksAdded: 0,
      tracksRemoved: 0,
      error: 'Request failed' as String?,
    );
  }

  /// Marks in-flight session work stale and cancels renewal without clearing
  /// credentials, so pending refreshes cannot apply mid account transition.
  void invalidateSession() {
    _sessionGeneration++;
    _refreshTimer?.cancel();
    _refreshTimer = null;
    _refreshing = null;
  }

  void clearAuth({bool keepRefreshToken = false}) {
    _sessionGeneration++;
    _jwt = '';
    _csrfToken = '';
    if (!keepRefreshToken) {
      _refreshToken = '';
    }
    _accessExpiresAt = null;
    _refreshExpiresAt = null;
    _refreshTimer?.cancel();
    _refreshTimer = null;
    _refreshing = null;
  }

  void applySession({
    required String accessToken,
    required String csrfToken,
    String refreshToken = '',
    int expiresIn = 0,
    int refreshExpiresIn = 0,
    int? installVersion,
  }) {
    if (installVersion != null && installVersion != _sessionInstall) return;
    _sessionInstall++;
    _sessionGeneration++;
    _jwt = accessToken;
    _csrfToken = csrfToken;
    if (refreshToken.isNotEmpty) {
      _refreshToken = refreshToken;
    }
    final now = DateTime.now();
    _accessExpiresAt = expiresIn > 0
        ? now.add(Duration(seconds: expiresIn))
        : null;
    _refreshExpiresAt = refreshExpiresIn > 0
        ? now.add(Duration(seconds: refreshExpiresIn))
        : null;
    _scheduleRefresh();
  }

  /// Revokes the refresh token backing the current session. Returns whether
  /// the server confirmed the revocation so callers can keep the token for a
  /// later retry instead of discarding the only copy of it.
  Future<bool> revokeSession() async {
    final token = _refreshToken;
    if (token.isEmpty && !kIsWeb) return true;
    try {
      final headers = _authHeaders();
      // On the web the cookie is the authoritative copy, and a login that
      // completed during logout may already have replaced it.
      if (!kIsWeb && token.isNotEmpty) {
        headers['X-Refresh-Token'] = token;
      }
      final response = await http
          .post(Uri.parse('$baseUrl/api/tawai/auth/logout'), headers: headers)
          .timeout(_authRequestTimeout);
      if (response.statusCode >= 200 && response.statusCode < 300) {
        return true;
      }
      log(
        'Logout failed with HTTP ${response.statusCode}',
        level: LogLevel.error,
      );
    } catch (e) {
      log('Logout request failed: $e', level: LogLevel.error);
    }
    return false;
  }

  Future<void> logout() async {
    final pendingLogin = _loggingIn;
    final pendingRefresh = _refreshing;
    invalidateSession();
    final epoch = SettingsManager.beginSessionTransition();
    // Let any response still in flight apply its cookies before the logout
    // request clears them, otherwise the browser can keep a session we just
    // declared logged out.
    final pending = <Future<bool>>[
      if (pendingLogin != null)
        pendingLogin.timeout(_authRequestTimeout, onTimeout: () => false),
      if (pendingRefresh != null)
        pendingRefresh.timeout(_authRequestTimeout, onTimeout: () => false),
    ];
    if (pending.isNotEmpty) {
      await Future.wait(pending).catchError((Object _) => const <bool>[]);
    }
    if (!SettingsManager.isCurrentSession(epoch)) return;
    final revoked = await revokeSession();
    if (!SettingsManager.isCurrentSession(epoch)) return;
    clearAuth(keepRefreshToken: !revoked);
  }

  void dispose() {
    SettingsManager.isLoggedIn.removeListener(_onLoginStateChanged);
    SettingsManager.serverHost.removeListener(restartPolling);
    SettingsManager.serverPort.removeListener(restartPolling);
    _stopPolling();
    _refreshTimer?.cancel();
    _refreshTimer = null;
  }
}
