import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:tawai/models/editable_tag_data.dart';
import 'package:tawai/models/stream_info.dart';
import 'package:tawai/src/bindings/bindings.dart';
import 'package:nadeko_ui/nadeko_ui.dart' show LogLevel, log;

class RinfService {
  static final RinfService _instance = RinfService._();
  static RinfService get instance => _instance;
  RinfService._();

  // ---------------------------------------------------------------------------
  // Crypt
  // ---------------------------------------------------------------------------

  Future<String?> decrypt(String encryptedKey) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DecryptResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DecryptRequest(id: id, encryptedKey: encryptedKey).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.decryptedKey.isNotEmpty
        ? signal.message.decryptedKey
        : null;
  }

  Future<String?> encrypt(String plainKey) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = EncryptResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    EncryptRequest(id: id, plainKey: plainKey).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.encryptedKey.isNotEmpty
        ? signal.message.encryptedKey
        : null;
  }

  Future<({String encryptedApiKey, String decryptedApiKey})> requestNewApiKey({
    required String userId,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = NewApiKey.rustSignalStream.where((s) => s.message.id == id);
    RequestNewApiKey(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return (
      encryptedApiKey: signal.message.encryptedApiKey,
      decryptedApiKey: signal.message.decryptedApiKey,
    );
  }

  Future<String> regenerateApiKey({required String userId}) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ApiKeyResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GenerateApiKeyRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.apiKey;
  }

  Future<bool> generateMasterKey() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GenerateMasterKeyResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GenerateMasterKeyRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<({bool success, String userId, String username})> login(
    String iuser,
    String ipass,
    String ruser,
    String rpass,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = LoginResult.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    Login(
      id: id,
      iuser: iuser,
      ipass: ipass,
      ruser: ruser,
      rpass: rpass,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      userId: signal.message.userId,
      username: signal.message.username,
    );
  }

  Future<
    ({
      bool success,
      bool unauthorized,
      String accessToken,
      String csrfToken,
      int expiresIn,
      String refreshToken,
      int refreshExpiresIn,
      String userId,
      String username,
      String displayName,
      String role,
      String? error,
    })
  >
  signInStoredAccount(String accountId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SignInStoredAccountResult.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SignInStoredAccount(id: id, accountId: accountId).sendSignalToRust();
    final signal = await stream.first;
    final message = signal.message;
    return (
      success: message.success,
      unauthorized: message.unauthorized,
      accessToken: message.accessToken,
      csrfToken: message.csrfToken,
      expiresIn: message.expiresIn.toInt(),
      refreshToken: message.refreshToken,
      refreshExpiresIn: message.refreshExpiresIn.toInt(),
      userId: message.userId,
      username: message.username,
      displayName: message.displayName,
      role: message.role,
      error: message.error,
    );
  }

  Future<
    ({
      bool found,
      String userId,
      String username,
      String displayName,
      String role,
    })
  >
  getUserById(String userId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetUserByIdResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetUserByIdRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return (
      found: signal.message.found,
      userId: signal.message.userId,
      username: signal.message.username,
      displayName: signal.message.displayName,
      role: signal.message.role,
    );
  }

  Future<
    ({
      bool found,
      String userId,
      String username,
      String displayName,
      String role,
    })
  >
  getUserByUsername(String username) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetUserByUsernameResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetUserByUsernameRequest(id: id, username: username).sendSignalToRust();
    final signal = await stream.first;
    return (
      found: signal.message.found,
      userId: signal.message.userId,
      username: signal.message.username,
      displayName: signal.message.displayName,
      role: signal.message.role,
    );
  }

  // ---------------------------------------------------------------------------
  // Library
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> getTracks({String? albumId}) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListTracksRequest(id: id, albumId: albumId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.tracks;
  }

  Future<List<AlbumInfo>> getAlbums({String? artistId, String? albumId}) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListAlbumsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListAlbumsRequest(
      id: id,
      artistId: artistId,
      albumId: albumId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.albums;
  }

  Future<List<ArtistInfo>> getArtists() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListArtistsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListArtistsRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.artists;
  }

  Future<List<PlaylistInfo>> getPlaylists() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListPlaylistsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListPlaylistsRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.playlists;
  }

  Future<String> createPlaylist(String userId, String name) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = CreatePlaylistResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    CreatePlaylistRequest(
      id: id,
      userId: userId,
      name: name,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.playlistId;
  }

  Future<bool> deletePlaylist(String playlistId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DeletePlaylistResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DeletePlaylistRequest(id: id, playlistId: playlistId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<({bool success, String? error})> deleteTrack(
    String userId,
    String trackId,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DeleteTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DeleteTrackRequest(
      id: id,
      userId: userId,
      trackId: trackId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (success: signal.message.success, error: signal.message.error);
  }

  // ---------------------------------------------------------------------------
  // Playlist tracks
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> getPlaylistTracks(String playlistId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetPlaylistTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetPlaylistTracksRequest(id: id, playlistId: playlistId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.tracks;
  }

  Future<bool> addTrackToPlaylist(String playlistId, String trackId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = AddTrackToPlaylistResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    AddTrackToPlaylistRequest(
      id: id,
      playlistId: playlistId,
      trackId: trackId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<bool> removeTrackFromPlaylist(
    String playlistId,
    String trackId,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = RemoveTrackFromPlaylistResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    RemoveTrackFromPlaylistRequest(
      id: id,
      playlistId: playlistId,
      trackId: trackId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<bool> reorderPlaylistTracks(
    String playlistId,
    List<String> trackIds,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ReorderPlaylistTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ReorderPlaylistTracksRequest(
      id: id,
      playlistId: playlistId,
      trackIds: trackIds,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  // ---------------------------------------------------------------------------
  // Playback
  // ---------------------------------------------------------------------------

  Future<({String filePath, String? error, List<List<String>>? headers})>
  playTrack(String? trackId, {TrackInfo? track}) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = PlayTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    PlayTrackRequest(id: id, trackId: trackId, track: track).sendSignalToRust();
    final signal = await stream.first;
    final headers = signal.message.headers
        ?.map((h) => [h.item1, h.item2])
        .toList();
    return (
      filePath: signal.message.filePath,
      error: signal.message.error,
      headers: headers,
    );
  }

  Future<PreviewTrackResponse> previewTrack(TrackInfo track) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = PreviewTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    PreviewTrackRequest(id: id, track: track).sendSignalToRust();
    final signal = await stream.first;
    if (signal.message.error != null) {
      log(
        "Error fetching preview for track ${track.title}: ${signal.message.error}",
        level: LogLevel.error,
      );
    }
    return signal.message;
  }

  Future<StreamProbeResult> probeStream(
    String? trackId, {
    TrackInfo? track,
    String? bitrate,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ProbeStreamResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ProbeStreamRequest(
      id: id,
      trackId: trackId,
      track: track,
      bitrate: bitrate,
    ).sendSignalToRust();
    final message = (await stream.first).message;
    final info = message.info;
    return StreamProbeResult(
      mode: StreamProbeResult.parseMode(message.mode),
      transport: info?.transport,
      container: info?.container,
      containerLong: info?.containerLong,
      codec: info?.codec,
      codecLong: info?.codecLong,
      bitrateKbps: info?.bitrateKbps,
      sampleRateHz: info?.sampleRateHz,
      bitDepth: info?.bitDepth,
      channels: info?.channels,
      durationSecs: info?.durationSecs,
      sizeBytes: info?.sizeBytes,
      error: message.error,
    );
  }

  Future<TrackInfo?> getTrackInfo(String trackId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetTrackRequest(id: id, trackId: trackId).sendSignalToRust();
    final signal = await stream.first;
    if (signal.message.error != null) return null;
    return signal.message.track;
  }

  Future<bool> reportPlayback(
    String userId,
    String trackId,
    String playedAt,
    String source,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ReportPlaybackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ReportPlaybackRequest(
      id: id,
      userId: userId,
      trackId: trackId,
      playedAt: playedAt,
      source: source,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<List<PlaybackRecord>> getHistory(
    String userId, {
    int limit = 50,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetHistoryResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetHistoryRequest(id: id, userId: userId, limit: limit).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.records;
  }

  // ---------------------------------------------------------------------------
  // Downloads (unified)
  // ---------------------------------------------------------------------------

  Future<List<DownloadRecord>> listDownloads(
    String userId, {
    String? source,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListDownloadsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListDownloadsRequest(
      id: id,
      userId: userId,
      source: source,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.downloads;
  }

  Future<DownloadSearchResponse> search(String sourceType, String query) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadSearchResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadSearchRequest(
      id: id,
      sourceType: sourceType,
      query: query,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  Future<({bool success, String downloadId, String? error})> create(
    String sourceType,
    String url,
    String dest,
    String userId, {
    String? extra,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadCreateResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadCreateRequest(
      id: id,
      sourceType: sourceType,
      url: url,
      dest: dest,
      userId: userId,
      extra: extra,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      downloadId: signal.message.downloadId,
      error: signal.message.error,
    );
  }

  Future<({bool success, String? error})> cancel(
    String sourceType,
    String downloadId, {
    String? extra,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadCancelResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadCancelRequest(
      id: id,
      sourceType: sourceType,
      downloadId: downloadId,
      extra: extra,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (success: signal.message.success, error: signal.message.error);
  }

  Future<({bool success, String? version, String? error})> testConnection(
    String sourceType, {
    String? url,
    String? token,
    String? username,
    String? password,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadTestConnectionResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadTestConnectionRequest(
      id: id,
      sourceType: sourceType,
      url: url,
      token: token,
      username: username,
      password: password,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      version: signal.message.version,
      error: signal.message.error,
    );
  }

  Future<String?> getCurrentVersion(String app) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetCurrentVersionResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetCurrentVersionRequest(id: id, app: app).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.version;
  }

  Future<
    ({
      String? version,
      String? tagName,
      String? releaseNotes,
      String? publishedAt,
      String? error,
    })
  >
  getLatestVersion(
    String owner,
    String repo, {
    bool nightly = false,
    bool atomic = true,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetLatestVersionResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetLatestVersionRequest(
      id: id,
      owner: owner,
      repo: repo,
      nightly: nightly,
      atomic: atomic,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      version: signal.message.version,
      tagName: signal.message.tagName,
      releaseNotes: signal.message.releaseNotes,
      publishedAt: signal.message.publishedAt,
      error: signal.message.error,
    );
  }

  Future<String?> compareVersions(List<String> versions) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = CompareVersionsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    CompareVersionsRequest(id: id, versions: versions).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.latest;
  }

  Future<({bool success, String info, String? error})> getInfo(
    String sourceType,
    String url,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadGetInfoResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadGetInfoRequest(
      id: id,
      sourceType: sourceType,
      url: url,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      info: signal.message.info,
      error: signal.message.error,
    );
  }

  Future<List<DownloadRecord>> pollDownloads(String userId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DownloadsPollResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DownloadsPollRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.downloads;
  }

  // ---------------------------------------------------------------------------
  // Settings
  // ---------------------------------------------------------------------------

  Future<bool> setUserSetting(String userId, String key, String value) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SetUserSettingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SetUserSettingRequest(
      id: id,
      userId: userId,
      key: key,
      value: value,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<String> getUserSetting(String userId, String key) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetUserSettingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetUserSettingRequest(id: id, userId: userId, key: key).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.value;
  }

  Future<Map<String, String>> getAllUserSettings(String userId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetAllUserSettingsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetAllUserSettingsRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.settings;
  }

  // ---------------------------------------------------------------------------
  // Cover
  // ---------------------------------------------------------------------------

  Future<Uint8List?> getAlbumCover(String albumId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetAlbumCoverResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetAlbumCoverRequest(id: id, albumId: albumId).sendSignalToRust();
    final signal = await stream.first;
    final cover = signal.message.cover;
    return cover != null ? Uint8List.fromList(cover) : null;
  }

  Future<Uint8List?> getTrackCover(String trackId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetTrackCoverResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetTrackCoverRequest(id: id, trackId: trackId).sendSignalToRust();
    final signal = await stream.first;
    final cover = signal.message.cover;
    return cover != null ? Uint8List.fromList(cover) : null;
  }

  // ---------------------------------------------------------------------------
  // Scan
  // ---------------------------------------------------------------------------

  Future<({bool started, String? error})> scanLibrary({
    required String userId,
    required bool force,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ScanLibraryResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ScanLibraryRequest(id: id, userId: userId, force: force).sendSignalToRust();
    final result = await stream.first;
    return (started: result.message.started, error: result.message.error);
  }

  Future<({bool running, ScanProgressSignal? progress})> getScanStatus() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ScanStatusResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ScanStatusRequest(id: id).sendSignalToRust();
    final result = await stream.first;
    return (running: result.message.running, progress: result.message.progress);
  }

  Future<({bool started, String? error})> scanSource({
    required String userId,
    required String sourceId,
    required bool force,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ScanSourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ScanSourceRequest(
      id: id,
      userId: userId,
      sourceId: sourceId,
      force: force,
    ).sendSignalToRust();
    final result = await stream.first;
    return (started: result.message.started, error: result.message.error);
  }

  Future<void> startPeriodicScan() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = StartPeriodicScanResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    StartPeriodicScanRequest(id: id).sendSignalToRust();
    await stream.first;
  }

  // ---------------------------------------------------------------------------
  // Library Sources
  // ---------------------------------------------------------------------------

  Future<List<LibrarySourceInfo>> listLibrarySources(String userId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListLibrarySourcesResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListLibrarySourcesRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.sources;
  }

  Future<List<LibrarySourceInfo>> listEditableSources(String userId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListEditableSourcesResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListEditableSourcesRequest(id: id, userId: userId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.sources;
  }

  Future<({String sourceId, bool success})> addLibrarySource(
    String userId,
    List<String> urls,
    String name,
    String sourceType, {
    String accessRule = 'all',
    SourceRulesPatchInfo? rules,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = AddLibrarySourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    AddLibrarySourceRequest(
      id: id,
      userId: userId,
      urls: urls,
      name: name,
      sourceType: sourceType,
      accessRule: accessRule,
      rules: rules ?? const SourceRulesPatchInfo(),
    ).sendSignalToRust();
    final signal = await stream.first;
    return (sourceId: signal.message.sourceId, success: signal.message.success);
  }

  Future<bool> removeLibrarySource(String userId, String sourceId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = RemoveLibrarySourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    RemoveLibrarySourceRequest(
      id: id,
      userId: userId,
      sourceId: sourceId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<bool> updateLibrarySource(
    String userId,
    String sourceId, {
    String? name,
    String? accessRule,
    SourceRulesPatchInfo? rules,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = UpdateLibrarySourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    UpdateLibrarySourceRequest(
      id: id,
      userId: userId,
      sourceId: sourceId,
      name: name,
      accessRule: accessRule,
      rules: rules ?? const SourceRulesPatchInfo(),
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<
    ({List<JellyfinLibraryInfo> libraries, List<ServerTestResult> results})
  >
  testSource(String sourceType, List<String> urls) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = TestSourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    TestSourceRequest(
      id: id,
      sourceType: sourceType,
      urls: urls,
    ).sendSignalToRust();
    final signal = await stream.first;
    if (signal.message.error != null && signal.message.error!.isNotEmpty) {
      throw Exception(signal.message.error);
    }
    return (
      libraries: signal.message.libraries,
      results: signal.message.results,
    );
  }

  // ---------------------------------------------------------------------------
  // Identify
  // ---------------------------------------------------------------------------

  Future<List<TrackInfo>> listUnidentifiedTracks({String? sourceId}) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListUnidentifiedTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListUnidentifiedTracksRequest(
      id: id,
      sourceId: sourceId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.tracks;
  }

  Future<List<TrackInfo>> listDownloadFolderTracks(String path) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListDownloadFolderTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListDownloadFolderTracksRequest(id: id, path: path).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.tracks;
  }

  Future<List<TrackInfo>> listTracksBySource(String sourceId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListTracksBySourceResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListTracksBySourceRequest(id: id, sourceId: sourceId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.tracks;
  }

  Future<String?> getAlbumMbid(String albumId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetAlbumMbidResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetAlbumMbidRequest(id: id, albumId: albumId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.mbid;
  }

  Future<List<MatchCandidate>> identifySingleTrack(String trackId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = IdentifySingleTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    IdentifySingleTrackRequest(id: id, trackId: trackId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.candidates;
  }

  Future<List<RecordingInfo>> searchMusicBrainz(String query) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = EnhancedSearchResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    EnhancedSearchRequest(id: id, query: query).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.recordings;
  }

  Future<GetReleaseTracksResponse> getReleaseTracks(String releaseId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetReleaseTracksResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetReleaseTracksRequest(id: id, releaseId: releaseId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  Future<RecordingInfo?> fetchRecording(String mbid) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FetchRecordingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FetchRecordingRequest(id: id, mbid: mbid).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.recording;
  }

  Future<({bool success, String? error, String? newFilePath})>
  applyIdentification({
    required String userId,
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
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ApplyIdentificationResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ApplyIdentificationRequest(
      id: id,
      userId: userId,
      trackId: trackId,
      title: title,
      artist: artist,
      artistMbid: artistMbid,
      albumArtist: albumArtist,
      albumArtistMbid: albumArtistMbid,
      artists: artists,
      albumArtists: albumArtists,
      artistSort: artistSort,
      albumArtistSort: albumArtistSort,
      album: album,
      albumMbid: albumMbid,
      albumDisambiguation: albumDisambiguation,
      releaseDate: releaseDate,
      originalDate: originalDate,
      releaseGroupMbid: releaseGroupMbid,
      releaseCountry: releaseCountry,
      releaseType: releaseType,
      recordLabel: recordLabel,
      media: media,
      trackNum: trackNum,
      discNum: discNum,
      totalTracks: totalTracks,
      totalDiscs: totalDiscs,
      mbidRecording: mbidRecording,
      mbidTrack: mbidTrack,
      isrc: isrc,
      comment: comment,
      copyright: copyright,
      script: script,
      genres: genres,
      lyrics: lyrics,
      coverBytes: coverBytes,
      filePath: filePath,
      targetSourceId: targetSourceId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      error: signal.message.error,
      newFilePath: signal.message.newFilePath,
    );
  }

  // ---------------------------------------------------------------------------
  // Tag editor (standalone file tag reader/writer)
  // ---------------------------------------------------------------------------

  Future<ReadFileTagsResponse> readFileTags(String path) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ReadFileTagsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ReadFileTagsRequest(id: id, path: path).sendSignalToRust();
    return (await stream.first).message;
  }

  Future<({bool success, String? error})> writeFileTags({
    required String path,
    required EditableTagData data,
    bool syncDatabase = true,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = WriteFileTagsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    WriteFileTagsRequest(
      id: id,
      path: path,
      syncDatabase: syncDatabase,
      title: data.title,
      artist: data.artist,
      artists: data.artists,
      album: data.album,
      albumArtist: data.albumArtist,
      albumArtists: data.albumArtists,
      genres: data.genres,
      trackNumber: data.trackNumber,
      discNumber: data.discNumber,
      totalTracks: data.totalTracks,
      totalDiscs: data.totalDiscs,
      releaseDate: data.releaseDate,
      originalDate: data.originalDate,
      media: data.media,
      script: data.script,
      recordLabel: data.recordLabel,
      releaseCountry: data.releaseCountry,
      releaseType: data.releaseType,
      isrc: data.isrc,
      mbidRecording: data.mbidRecording,
      mbidTrack: data.mbidTrack,
      mbidArtist: data.mbidArtist,
      mbidRelease: data.mbidRelease,
      mbidReleaseArtist: data.mbidReleaseArtist,
      mbidReleaseGroup: data.mbidReleaseGroup,
      artistSort: data.artistSort,
      albumArtistSort: data.albumArtistSort,
      comment: data.comment,
      copyright: data.copyright,
      lyrics: data.lyrics,
      cover: data.cover,
      clearCover: data.clearCover,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (success: signal.message.success, error: signal.message.error);
  }

  Future<ReadFileTagsResponse> readFileTagsBytes(
    String filename,
    Uint8List bytes,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ReadFileTagsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ReadFileTagsBytesRequest(
      id: id,
      filename: filename,
      bytes: bytes,
    ).sendSignalToRust();
    return (await stream.first).message;
  }

  Future<({bool success, Uint8List? bytes, String? error})> writeFileTagsBytes({
    required String filename,
    required Uint8List bytes,
    required EditableTagData data,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = WriteFileTagsBytesResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    WriteFileTagsBytesRequest(
      id: id,
      filename: filename,
      bytes: bytes,
      title: data.title,
      artist: data.artist,
      artists: data.artists,
      album: data.album,
      albumArtist: data.albumArtist,
      albumArtists: data.albumArtists,
      genres: data.genres,
      trackNumber: data.trackNumber,
      discNumber: data.discNumber,
      totalTracks: data.totalTracks,
      totalDiscs: data.totalDiscs,
      releaseDate: data.releaseDate,
      originalDate: data.originalDate,
      media: data.media,
      script: data.script,
      recordLabel: data.recordLabel,
      releaseCountry: data.releaseCountry,
      releaseType: data.releaseType,
      isrc: data.isrc,
      mbidRecording: data.mbidRecording,
      mbidTrack: data.mbidTrack,
      mbidArtist: data.mbidArtist,
      mbidRelease: data.mbidRelease,
      mbidReleaseArtist: data.mbidReleaseArtist,
      mbidReleaseGroup: data.mbidReleaseGroup,
      artistSort: data.artistSort,
      albumArtistSort: data.albumArtistSort,
      comment: data.comment,
      copyright: data.copyright,
      lyrics: data.lyrics,
      cover: data.cover,
      clearCover: data.clearCover,
    ).sendSignalToRust();
    final signal = await stream.first;
    final result = signal.message;
    return (
      success: result.success,
      bytes: result.success ? Uint8List.fromList(result.bytes) : null,
      error: result.error,
    );
  }

  // ---------------------------------------------------------------------------
  // Tagging
  // ---------------------------------------------------------------------------

  Future<String> createTagging(String name, String description) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = CreateTaggingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    CreateTaggingRequest(
      id: id,
      name: name,
      description: description,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<String> putTagging(String name, String tag) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = PutTaggingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    PutTaggingRequest(id: id, name: name, tag: tag).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  // ---------------------------------------------------------------------------
  // Account
  // ---------------------------------------------------------------------------

  Future<List<UserListItem>> listUsers() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ListUsersResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ListUsersRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.users;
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
  updateAccount({
    required String operatorUserId,
    required String operatorPassword,
    required String targetUserId,
    String? newUsername,
    String? newPassword,
    String? newDisplayName,
    String? role,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = UpdateAccountResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    UpdateAccountRequest(
      id: id,
      operatorUserId: operatorUserId,
      operatorPassword: operatorPassword,
      targetUserId: targetUserId,
      newUsername: newUsername,
      newPassword: newPassword,
      displayName: newDisplayName,
      role: role,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      userId: signal.message.userId,
      username: signal.message.username,
      displayName: signal.message.displayName,
      role: signal.message.role,
      apiKey: signal.message.apiKey,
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
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = CreateAccountResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    CreateAccountRequest(
      id: id,
      adminUsername: adminUsername,
      adminPassword: adminPassword,
      username: username,
      password: password,
      displayName: displayName,
      role: role,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (
      success: signal.message.success,
      userId: signal.message.userId,
      username: signal.message.username,
      displayName: signal.message.displayName,
      role: signal.message.role,
      apiKey: signal.message.apiKey,
    );
  }

  Future<({bool success, String username})> deleteUser({
    required String adminUsername,
    required String adminPassword,
    required String targetUsername,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = DeleteAccountResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    DeleteAccountRequest(
      id: id,
      adminUsername: adminUsername,
      adminPassword: adminPassword,
      targetUsername: targetUsername,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (success: signal.message.success, username: signal.message.username);
  }

  Future<bool> verifyPassword(String userId, String password) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = VerifyPasswordResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    VerifyPasswordRequest(
      id: id,
      userId: userId,
      password: password,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.valid;
  }

  // ---------------------------------------------------------------------------
  // System
  // ---------------------------------------------------------------------------

  Future<bool> setTawaiHome(String path, String deviceId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SetTawaiHomeResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SetTawaiHome(id: id, path: path, deviceId: deviceId).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  Future<bool> initDatabase() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = InitDatabaseResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    InitDatabase(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  void startServer({required int port}) {
    StartServer(port: port).sendSignalToRust();
  }

  Future<
    ({
      bool success,
      String? error,
      Map<String, dynamic>? settings,
      bool isFirstRun,
    })
  >
  initConfig() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = InitConfigResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    InitConfig(id: id).sendSignalToRust();
    final signal = await stream.first;
    Map<String, dynamic>? settings;
    final json = signal.message.settingsJson;
    if (json != null && json.isNotEmpty) {
      try {
        settings = jsonDecode(json) as Map<String, dynamic>;
      } catch (_) {}
    }
    return (
      success: signal.message.success,
      error: signal.message.error,
      settings: settings,
      isFirstRun: signal.message.isFirstRun,
    );
  }

  Future<Map<String, dynamic>?> getGlobalSettings() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GlobalSettingsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetGlobalSettingsRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    final json = signal.message.settingsJson;
    if (json != null && json.isNotEmpty) {
      try {
        return jsonDecode(json) as Map<String, dynamic>;
      } catch (_) {}
    }
    return null;
  }

  Future<({bool success, String? error})> saveConfig(
    Map<String, dynamic> settings,
  ) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SaveConfigResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SaveConfigRequest(
      id: id,
      settingsJson: jsonEncode(settings),
    ).sendSignalToRust();
    final signal = await stream.first;
    return (success: signal.message.success, error: signal.message.error);
  }

  /// Persists device-local settings in this device's own config file.
  /// The given values are merged into the existing config.
  Future<bool> saveLocalConfig(Map<String, dynamic> settings) async {
    final result = await saveConfig(settings);
    if (!result.success) {
      log(
        'Failed to save local config: ${result.error ?? 'unknown error'}',
        level: LogLevel.error,
      );
    }
    return result.success;
  }

  Stream<LogSignal> get logSignal =>
      LogSignal.rustSignalStream.map((s) => s.message);

  // ---------------------------------------------------------------------------
  // Fingerprint track
  // ---------------------------------------------------------------------------

  Future<RecordingInfo?> fingerprintTrack(
    String? trackId, {
    String? filePath,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FingerprintTrackResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FingerprintTrackRequest(
      id: id,
      trackId: trackId,
      filePath: filePath,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.recording;
  }

  // ---------------------------------------------------------------------------
  // Fetch lyrics
  // ---------------------------------------------------------------------------

  Future<LyricsResult?> fetchLyrics({
    required String title,
    required String artist,
    String? album,
    double? duration,
    bool preferSync = true,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FetchLyricsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FetchLyricsRequest(
      id: id,
      title: title,
      artist: artist,
      album: album,
      duration: duration,
      preferSync: preferSync,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.result;
  }

  Future<List<LyricsResult>> searchLyrics({
    required String query,
    bool preferSync = true,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SearchLyricsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SearchLyricsRequest(
      id: id,
      query: query,
      preferSync: preferSync,
    ).sendSignalToRust();
    final signal = await stream.first;
    if (signal.message.error != null) {
      log('searchLyrics error: ${signal.message.error}', level: LogLevel.error);
    }
    return signal.message.results;
  }

  // ---------------------------------------------------------------------------
  // Tools
  // ---------------------------------------------------------------------------

  Future<GetLibraryStatsResponse?> getLibraryStats() async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetLibraryStatsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetLibraryStatsRequest(id: id).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // Naming format preview
  // ---------------------------------------------------------------------------

  /// Preview a naming pattern.
  ///
  /// [pattern] is an explicit override. When it is `null` the hub resolves the
  /// global naming pattern from the live config.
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
    String userId = '',
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FormatNamingPreviewResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FormatNamingPreviewRequest(
      id: id,
      pattern: pattern,
      title: title,
      artist: artist,
      albumArtist: albumArtist,
      album: album,
      releaseDate: releaseDate,
      trackNumber: trackNumber,
      discNumber: discNumber,
      albumDisambiguation: albumDisambiguation,
      totalDiscs: totalDiscs,
      trackId: trackId,
      targetSourceId: targetSourceId,
      filePath: filePath,
      userId: userId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return (result: signal.message.result, pattern: signal.message.pattern);
  }

  // ---------------------------------------------------------------------------
  // Rename
  // ---------------------------------------------------------------------------

  /// Preview a batch rename.
  ///
  /// [pattern] is an explicit override. When it is `null` the hub resolves the
  /// global naming pattern from the live config, so the preview always uses the
  /// admin-configured pattern.
  Future<BatchRenamePreviewResponse?> batchRenamePreview({
    required List<String> filePaths,
    required String userId,
    String? pattern,
    String? sourceId,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = BatchRenamePreviewResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    BatchRenamePreviewRequest(
      id: id,
      filePaths: filePaths,
      userId: userId,
      pattern: pattern,
      sourceId: sourceId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  /// Apply a batch rename.
  ///
  /// The apply always renames with the global naming pattern from the hub's
  /// live config — the request carries no pattern, so a client snapshot can
  /// never drive a mutation.
  Future<BatchRenameApplyResponse?> batchRenameApply({
    required List<String> filePaths,
    required List<String> trackIds,
    required String userId,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = BatchRenameApplyResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    BatchRenameApplyRequest(
      id: id,
      filePaths: filePaths,
      trackIds: trackIds,
      userId: userId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  /// Check which files don't follow the naming convention.
  ///
  /// [pattern] is an explicit override. When it is `null` the hub resolves the
  /// global naming pattern from the live config.
  Future<CheckNamingConventionResponse?> checkNamingConvention({
    required String userId,
    String? sourceId,
    String? pattern,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = CheckNamingConventionResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    CheckNamingConventionRequest(
      id: id,
      sourceId: sourceId,
      userId: userId,
      pattern: pattern,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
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
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FindMissingMetadataResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FindMissingMetadataRequest(
      id: id,
      checkTitle: checkTitle,
      checkArtist: checkArtist,
      checkAlbum: checkAlbum,
      checkGenre: checkGenre,
      checkYear: checkYear,
      checkTrackNumber: checkTrackNumber,
      checkCover: checkCover,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // Write Track Lyrics
  // ---------------------------------------------------------------------------

  Future<WriteTrackLyricsResponse?> writeTrackLyrics({
    required String trackId,
    required String lyrics,
    required bool synced,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = WriteTrackLyricsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    WriteTrackLyricsRequest(
      id: id,
      trackId: trackId,
      lyrics: lyrics,
      synced: synced,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // Romajize Lyrics
  // ---------------------------------------------------------------------------

  Future<RomajizeLyricsResponse?> romajizeLyrics({
    required String lyrics,
    required bool synced,
    String? lang,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = RomajizeLyricsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    RomajizeLyricsRequest(
      id: id,
      lyrics: lyrics,
      synced: synced,
      lang: lang,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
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
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = FindDuplicatesResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    FindDuplicatesRequest(
      id: id,
      checkFingerprint: checkFingerprint,
      checkMbid: checkMbid,
      checkFileSizeDuration: checkFileSizeDuration,
      checkTitleArtist: checkTitleArtist,
      minConfidence: minConfidence,
      sourceId: sourceId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Update Now Playing
  // ---------------------------------------------------------------------------

  Future<bool> updateNowPlaying(String userId, String trackId) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = UpdateNowPlayingResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    UpdateNowPlayingRequest(
      id: id,
      userId: userId,
      trackId: trackId,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message.success;
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Get Recommendations
  // ---------------------------------------------------------------------------

  Future<GetLBRecommendationsResponse?> getLBRecommendations(
    String userId, {
    required String recType,
    int? count,
    int? offset,
    int? index,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = GetLBRecommendationsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    GetLBRecommendationsRequest(
      id: id,
      userId: userId,
      recType: recType,
      count: count,
      offset: offset,
      index: index,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Validate Token
  // ---------------------------------------------------------------------------

  Future<ValidateLBTokenResponse?> validateLBToken(String token) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = ValidateLBTokenResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    ValidateLBTokenRequest(id: id, token: token).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }

  // ---------------------------------------------------------------------------
  // ListenBrainz: Sync Recommendation Tracks (consolidated)
  // ---------------------------------------------------------------------------

  Future<SyncRecsResponse?> syncRecs({
    required String userId,
    required String includedKeys,
  }) async {
    final id = DateTime.now().microsecondsSinceEpoch.toString();
    final stream = SyncRecsResponse.rustSignalStream.where(
      (s) => s.message.id == id,
    );
    SyncRecsRequest(
      id: id,
      userId: userId,
      includedKeys: includedKeys,
    ).sendSignalToRust();
    final signal = await stream.first;
    return signal.message;
  }
}
