import 'dart:async';
import 'dart:math' as math;

import 'package:flutter/foundation.dart';
import 'package:just_audio/just_audio.dart';
import 'package:just_audio_media_kit/just_audio_media_kit.dart';
import 'package:synchronized/synchronized.dart';

import 'package:tawai/src/bindings/bindings.dart';
import 'package:tawai/models/stream_info.dart';
import 'package:tawai/ui/app.dart';
import 'package:tawai/utils/bridge_service.dart';
import 'package:tawai/utils/image_cache.dart';
import 'package:tawai/utils/rinf_service.dart';
import 'package:tawai/utils/settings.dart' show SettingsManager;
import 'package:tawai/utils/helper.dart';
import 'package:nadeko_ui/nadeko_ui.dart'
    show LogLevel, log, AppSnackBar, SnackType;

import 'audio_handler.dart';

class QueueItem {
  final TrackInfo track;
  final SourceCache? source;

  const QueueItem({required this.track, this.source});

  QueueItem copyWith({TrackInfo? track, SourceCache? source}) {
    return QueueItem(track: track ?? this.track, source: source ?? this.source);
  }
}

class QueueState {
  final List<QueueItem> items;
  final int currentIndex;

  const QueueState({this.items = const [], this.currentIndex = 0});

  QueueItem? get currentItem => items.isNotEmpty ? items[currentIndex] : null;

  TrackInfo? get currentTrack => currentItem?.track;
}

class PlaybackService {
  static final PlaybackService _instance = PlaybackService._();
  static PlaybackService get instance => _instance;
  PlaybackService._();

  final AudioPlayer _player = AudioPlayer();

  final playerState = ValueNotifier<PlayerState>(
    PlayerState(false, ProcessingState.idle),
  );
  final position = ValueNotifier<Duration>(Duration.zero);
  final duration = ValueNotifier<Duration>(Duration.zero);
  final buffered = ValueNotifier<Duration>(Duration.zero);
  final volume = ValueNotifier<double>(1.0);
  final queue = ValueNotifier<QueueState>(QueueState());
  final shuffleModeEnabled = ValueNotifier<bool>(false);
  final loopMode = ValueNotifier<LoopMode>(LoopMode.off);
  final streamInfo = ValueNotifier<StreamInfo?>(null);

  TrackInfo? get currentTrack => queue.value.currentTrack;

  /// The `audio_service` handler attached by the app entry point on platforms
  TawaiAudioHandler? audioHandler;

  final Lock _actionLock = Lock();
  final Map<({String trackId, String bitrate}), Future<SourceCache?>>
  _inflight = {};
  static const int _prefetchAhead = 2;
  static const int _prefetchBehind = 2;

  String? _loadedTrackId;
  DateTime? _trackStartTime;
  List<QueueItem> _orderedItems = const [];
  _PreviewRestore? _previewRestore;
  int _sourceGeneration = 0;
  int _probeGeneration = 0;

  late StreamSubscription<PlayerState> _playerStateSub;
  late StreamSubscription<Duration> _positionSub;
  late StreamSubscription<Duration?> _durationSub;
  late StreamSubscription<Duration> _bufferedSub;

  double _userVolume = 1.0;
  late VoidCallback _replayGainEnabledSub;
  late VoidCallback _replayGainPreampSub;
  late VoidCallback _bitrateSub;

  void init() {
    JustAudioMediaKit.ensureInitialized();

    _playerStateSub = _player.playerStateStream.listen((state) {
      playerState.value = state;
      if (state.processingState == ProcessingState.completed) {
        final gen = _sourceGeneration;
        unawaited(_handleCompleted(gen));
      }
    });
    _positionSub = _player.positionStream.listen((pos) {
      position.value = pos;
    });
    _durationSub = _player.durationStream.listen((dur) {
      duration.value = dur ?? Duration.zero;
    });
    _bufferedSub = _player.bufferedPositionStream.listen((b) {
      buffered.value = b;
    });
    _userVolume = SettingsManager.playbackVolume.value;
    volume.value = _userVolume;
    _player.setVolume(_userVolume);
    // Loop and shuffle are device settings that survive a queue reset.
    loopMode.value = _loopFromSetting(SettingsManager.playbackLoopMode.value);
    shuffleModeEnabled.value = SettingsManager.playbackShuffle.value;
    _replayGainEnabledSub = () {
      unawaited(_applyEffectiveVolume());
    };
    SettingsManager.replayGainEnabled.addListener(_replayGainEnabledSub);
    _replayGainPreampSub = () {
      unawaited(_applyEffectiveVolume());
    };
    SettingsManager.replayGainPreamp.addListener(_replayGainPreampSub);
    _bitrateSub = _invalidateStaleSources;
    SettingsManager.preferredBitrate.addListener(_bitrateSub);
  }

  void dispose() {
    _playerStateSub.cancel();
    _positionSub.cancel();
    _durationSub.cancel();
    _bufferedSub.cancel();
    SettingsManager.replayGainEnabled.removeListener(_replayGainEnabledSub);
    SettingsManager.replayGainPreamp.removeListener(_replayGainPreampSub);
    SettingsManager.preferredBitrate.removeListener(_bitrateSub);
    playerState.dispose();
    position.dispose();
    duration.dispose();
    buffered.dispose();
    volume.dispose();
    queue.dispose();
    shuffleModeEnabled.dispose();
    loopMode.dispose();
    streamInfo.dispose();
    _player.dispose();
  }

  Future<bool> play(List<TrackInfo> tracks, {int startIndex = 0}) async {
    if (tracks.isEmpty) return false;
    return _actionLock.synchronized(() async {
      await _reset();
      playerState.value = PlayerState(false, ProcessingState.loading);
      final idx = startIndex.clamp(0, tracks.length - 1).toInt();
      _orderedItems = [for (final t in tracks) QueueItem(track: t)];
      var items = _orderedItems;
      var playIdx = idx;
      if (shuffleModeEnabled.value) {
        // Keep the requested track first and shuffle everything after it.
        final first = items[idx];
        final rest = [...items]..removeAt(idx);
        rest.shuffle();
        items = [first, ...rest];
        playIdx = 0;
      }
      queue.value = QueueState(items: items, currentIndex: playIdx);
      final ok = await _loadTrackAt(playIdx);
      if (!ok) {
        playerState.value = PlayerState(false, ProcessingState.idle);
        return false;
      }
      return true;
    });
  }

  /// Starts a preview, or pauses/resumes it when [rec] is already the active
  /// preview. Does not restart an in-progress preview from the beginning.
  Future<void> togglePreview(DiscoveryRecording rec) async {
    final track = currentTrack;
    final isActivePreview =
        _previewRestore != null &&
        track?.id == rec.id &&
        track?.source == 'preview';

    if (!isActivePreview) {
      await preview(rec);
      return;
    }

    // Ignore taps while the preview source is still being fetched/loaded.
    final state = playerState.value;
    if (state.processingState == ProcessingState.loading ||
        state.processingState == ProcessingState.buffering) {
      return;
    }

    await togglePlayPause();
  }

  Future<void> preview(DiscoveryRecording rec) async {
    await _actionLock.synchronized(() async {
      final q = queue.value;
      _previewRestore ??= _PreviewRestore(
        items: List<QueueItem>.of(q.items),
        index: q.currentIndex,
        position: position.value,
        playing: playerState.value.playing,
      );

      final syntheticTrack = trackFromRecording(rec);

      playerState.value = PlayerState(false, ProcessingState.loading);
      await _player.stop();
      queue.value = QueueState(
        items: [QueueItem(track: syntheticTrack)],
        currentIndex: 0,
      );
      _clearStreamInfo();

      final result = await BridgeService.instance.previewTrack(syntheticTrack);
      if (result.error != null || result.url == null) {
        log('Preview error: ${result.error}', level: LogLevel.error);
        await _restoreAfterPreview();
        return;
      }

      final item = QueueItem(
        track: syntheticTrack,
        source: SourceCache(result.url!, null, bitrate: null),
      );
      queue.value = QueueState(items: [item], currentIndex: 0);
      _loadedTrackId = rec.id;
      _sourceGeneration++;
      await _player.setAudioSource(_buildSource(item.track, item.source!));
      await _applyEffectiveVolume();
      _beginTrack(syntheticTrack);
      _startPlayback();
      _scheduleProbe(item.track, item.source!);
    });
  }

  /// Builds a synthetic [TrackInfo] from a discovery recording, used for
  /// previewing and for the download flow.
  static TrackInfo trackFromRecording(DiscoveryRecording rec) {
    return TrackInfo(
      id: rec.id,
      title: rec.title,
      albumId: '',
      albumTitle: rec.albumTitle ?? '',
      artistsString: rec.artist,
      artists: [
        ArtistInfo(
          id: rec.artistId ?? rec.artist,
          name: rec.artist,
          sortName: null,
          mbid: rec.artistId,
          thumbnailUrl: null,
          albumCount: 0,
          trackCount: 0,
        ),
      ],
      trackNum: null,
      discNum: null,
      durationSecs: rec.durationSecs,
      filePath: '',
      fileSize: null,
      bitrate: null,
      mbidRecording: rec.id,
      artistMbid: rec.artistId,
      releaseMbid: null,
      lyrics: null,
      releaseDate: null,
      source: 'preview',
      sourceType: 'preview',
      genres: [],
    );
  }

  /// Plays an audio file received from outside the app (e.g. shared from
  /// another Android app) directly from its local path, without touching the
  /// library or triggering scrobbling/now-playing updates.
  Future<bool> playExternalFile(String path) => playExternalFiles([path]);

  /// Plays audio files received from outside the app (e.g. from a file
  /// association) directly from their local paths, without touching the library
  /// or triggering scrobbling/now-playing updates.
  ///
  /// [paths] replace whatever was queued, with the first one playing and the
  /// rest following it. Paths whose tags cannot be read still play, using the
  /// file name as the title, and the whole call is a no-op if none of them
  /// resolve.
  Future<bool> playExternalFiles(List<String> paths) async {
    final items = <QueueItem>[];
    for (final path in paths) {
      final track = await _buildExternalTrack(path);
      if (track == null) continue;
      items.add(QueueItem(track: track, source: SourceCache(path, null)));
    }
    if (items.isEmpty) return false;

    final first = items.first;
    return _actionLock.synchronized(() async {
      await _reset();
      playerState.value = PlayerState(false, ProcessingState.loading);
      _orderedItems = items;
      if (shuffleModeEnabled.value) {
        final first = items.first;
        final rest = [...items]..removeAt(0);
        rest.shuffle();
        queue.value = QueueState(items: [first, ...rest], currentIndex: 0);
      } else {
        queue.value = QueueState(items: items, currentIndex: 0);
      }
      _loadedTrackId = first.track.id;
      _sourceGeneration++;
      await _player.setAudioSource(_buildSource(first.track, first.source!));
      await _applyEffectiveVolume();
      _startPlayback();
      _scheduleProbe(first.track, first.source!);
      return true;
    });
  }

  /// Builds a synthetic [TrackInfo] for an external audio file, preferring
  /// embedded tags. Falls back to the file name when the format is unsupported
  /// by the tag reader (missing/empty tags or zero duration).
  Future<TrackInfo?> _buildExternalTrack(String path) async {
    ReadFileTagsResponse? tags;
    try {
      // External files always live on this device, so their tags must be read
      // by the local runtime. BridgeService would send the path to the remote
      // server, which cannot see Android paths and returns an error.
      tags = await RinfService.instance.readFileTags(path);
    } catch (e) {
      log('readFileTags failed for $path: $e', level: LogLevel.error);
    }
    final fallback =
        tags == null || tags.error != null || tags.durationSecs <= 0;

    final filename = basename(path);
    final ext = extension(path);
    final withoutExt = ext.isEmpty
        ? filename
        : filename.substring(0, filename.length - ext.length);
    final title = !fallback && tags.title.isNotEmpty ? tags.title : withoutExt;
    final artist = fallback ? '' : tags.artist;

    final id = 'external_${DateTime.now().microsecondsSinceEpoch}';
    if (!fallback && tags.cover != null && tags.cover!.isNotEmpty) {
      AppImageCache.instance.seedCover(
        trackId: id,
        bytes: Uint8List.fromList(tags.cover!),
      );
    }

    return TrackInfo(
      id: id,
      title: title,
      albumId: '',
      albumTitle: fallback ? '' : tags.album,
      artistsString: artist,
      artists: artist.isEmpty
          ? []
          : [
              ArtistInfo(
                id: artist,
                name: artist,
                sortName: null,
                mbid: null,
                thumbnailUrl: null,
                albumCount: 0,
                trackCount: 0,
              ),
            ],
      trackNum: fallback ? null : tags.trackNumber,
      discNum: fallback ? null : tags.discNumber,
      durationSecs: fallback ? null : tags.durationSecs,
      filePath: path,
      fileSize: null,
      bitrate: null,
      mbidRecording: null,
      artistMbid: null,
      releaseMbid: null,
      lyrics: fallback ? null : tags.lyrics,
      releaseDate: fallback ? null : tags.releaseDate,
      source: 'external',
      sourceType: 'external',
      genres: fallback ? [] : tags.genres,
    );
  }

  Future<void> playNext() async {
    await _actionLock.synchronized(() async {
      final q = queue.value;
      if (q.items.isEmpty) return;
      _scrobbleIfNeeded(q.currentTrack);
      var next = q.currentIndex + 1;
      if (next >= q.items.length) {
        if (loopMode.value == LoopMode.all) {
          next = 0;
        } else {
          await _finish();
          return;
        }
      }
      await _advanceTo(next);
    });
  }

  Future<void> playPrevious() async {
    await _actionLock.synchronized(() async {
      final q = queue.value;
      if (q.items.isEmpty) return;
      if (position.value > const Duration(seconds: 15) || q.currentIndex == 0) {
        await seek(Duration.zero);
        return;
      }
      _scrobbleIfNeeded(q.currentTrack);
      await _advanceTo(q.currentIndex - 1);
    });
  }

  Future<void> playTrackAt(int index) async {
    await _actionLock.synchronized(() async {
      final q = queue.value;
      if (q.items.isEmpty || index < 0 || index >= q.items.length) return;
      _scrobbleIfNeeded(q.currentTrack);
      queue.value = QueueState(items: q.items, currentIndex: index);
      await _loadTrackAt(index);
    });
  }

  Future<void> queueNext(TrackInfo track) async {
    final q = queue.value;
    if (q.items.isEmpty) return;
    final insertAt = q.currentIndex + 1;
    final newItems = List<QueueItem>.of(q.items)
      ..insert(insertAt, QueueItem(track: track));
    queue.value = QueueState(items: newItems, currentIndex: q.currentIndex);

    final curId = q.currentItem?.track.id;
    final orderIdx = curId == null
        ? -1
        : _orderedItems.indexWhere((i) => i.track.id == curId);
    final newOrdered = List<QueueItem>.of(_orderedItems)
      ..insert(orderIdx == -1 ? 0 : orderIdx + 1, QueueItem(track: track));
    _orderedItems = newOrdered;

    unawaited(_prefetchWindow());
  }

  Future<void> queueLast(TrackInfo track) async {
    final q = queue.value;
    final newItems = List<QueueItem>.of(q.items)..add(QueueItem(track: track));
    queue.value = QueueState(items: newItems, currentIndex: q.currentIndex);
    _orderedItems = [..._orderedItems, QueueItem(track: track)];
    unawaited(_prefetchWindow());
  }

  Future<void> removeFromQueue(int index) async {
    await _actionLock.synchronized(() async {
      final q = queue.value;
      if (index < 0 || index >= q.items.length) return;
      final removedId = q.items[index].track.id;
      _inflight.removeWhere((key, _) => key.trackId == removedId);
      _orderedItems = [
        for (final i in _orderedItems)
          if (i.track.id != removedId) i,
      ];
      final newItems = List<QueueItem>.of(q.items)..removeAt(index);
      if (newItems.isEmpty) {
        await _reset();
        return;
      }
      final newIdx = index < q.currentIndex
          ? q.currentIndex - 1
          : index == q.currentIndex
          ? q.currentIndex.clamp(0, newItems.length - 1).toInt()
          : q.currentIndex;
      queue.value = QueueState(items: newItems, currentIndex: newIdx);
      if (index == q.currentIndex && _loadedTrackId == removedId) {
        await _advanceTo(newIdx);
      } else {
        unawaited(_prefetchWindow());
      }
    });
  }

  /// Removes every queued occurrence of a track (e.g. after it is deleted
  /// from the library). If the currently playing track is removed, playback
  /// advances to the next one.
  Future<void> removeTrackFromQueue(String trackId) async {
    while (true) {
      final idx = queue.value.items.indexWhere((i) => i.track.id == trackId);
      if (idx < 0) break;
      await removeFromQueue(idx);
    }
  }

  Future<void> moveQueueItem(int from, int to) async {
    final q = queue.value;
    if (from < 0 || from >= q.items.length || to < 0 || to >= q.items.length) {
      return;
    }
    final idsBefore = [for (final i in q.items) i.track.id];
    final newItems = List<QueueItem>.of(q.items);
    final item = newItems.removeAt(from);
    newItems.insert(to, item);
    final idsAfter = [for (final i in newItems) i.track.id];
    _orderedItems = [
      for (final id in idsAfter) _orderedItems[idsBefore.indexOf(id)],
    ];
    var newIdx = q.currentIndex;
    if (from == q.currentIndex) {
      newIdx = to;
    } else if (from < q.currentIndex && to >= q.currentIndex) {
      newIdx = q.currentIndex - 1;
    } else if (from > q.currentIndex && to <= q.currentIndex) {
      newIdx = q.currentIndex + 1;
    }
    queue.value = QueueState(items: newItems, currentIndex: newIdx);
  }

  Future<void> toggleShuffle({bool? force}) async {
    final enable = force ?? !shuffleModeEnabled.value;
    if (enable == shuffleModeEnabled.value) return;
    final q = queue.value;
    final currentId = q.currentItem?.track.id;
    if (enable) {
      _orderedItems = List<QueueItem>.of(q.items);
      final shuffled = List<QueueItem>.of(q.items)..shuffle();
      final idx = currentId != null
          ? shuffled.indexWhere((i) => i.track.id == currentId)
          : 0;
      queue.value = QueueState(
        items: shuffled,
        currentIndex: idx >= 0 ? idx : 0,
      );
    } else {
      final restored = _orderedItems;
      final idx = currentId != null
          ? restored.indexWhere((i) => i.track.id == currentId)
          : 0;
      queue.value = QueueState(
        items: List<QueueItem>.of(restored),
        currentIndex: idx >= 0 ? idx : 0,
      );
    }
    shuffleModeEnabled.value = enable;
    SettingsManager.playbackShuffle.value = enable;
    unawaited(_prefetchWindow());
  }

  void cycleLoopMode() {
    const modes = [LoopMode.off, LoopMode.all, LoopMode.one];
    final next = (modes.indexOf(loopMode.value) + 1) % modes.length;
    setLoopMode(modes[next]);
  }

  Future<void> clearQueue() async {
    await _actionLock.synchronized(() => _reset());
  }

  Future<void> togglePlayPause() async {
    if (playerState.value.playing) {
      await _player.pause();
    } else {
      _startPlayback();
    }
  }

  void _startPlayback() {
    unawaited(
      _player.play().catchError((Object e, StackTrace st) {
        log('play failed: $e', level: LogLevel.error);
      }),
    );
  }

  Future<void> resume() async {
    _startPlayback();
  }

  Future<void> pause() async {
    await _player.pause();
  }

  Future<void> setLoopMode(LoopMode mode) async {
    loopMode.value = mode;
    SettingsManager.playbackLoopMode.value = _loopToSetting(mode);
  }

  Future<void> seek(Duration pos) async {
    await _player.seek(pos);
  }

  Future<void> setVolume(double vol) async {
    final clamped = vol.clamp(0.0, 1.0).toDouble();
    _userVolume = clamped;
    await _applyEffectiveVolume();
    volume.value = clamped;
    SettingsManager.playbackVolume.value = clamped;
  }

  /// Nudge the volume by [delta], e.g. one scroll-wheel notch. Reads the last
  /// requested value synchronously so fast successive calls accumulate instead
  /// of racing the async [setVolume].
  void adjustVolume(double delta) {
    setVolume(_userVolume + delta);
  }

  /// Effective ReplayGain gain in dB for a track, including preamp, capped so
  /// the track's peak cannot be driven past full scale (clipping).
  /// Returns 0.0 when disabled or the track has no gain value.
  double _gainDb(TrackInfo? track) {
    if (!SettingsManager.replayGainEnabled.value) return 0.0;
    final g = track?.trackGain;
    if (g == null) return 0.0;
    final preamp = SettingsManager.replayGainPreamp.value;
    final desired = (g + preamp).clamp(-15.0, 15.0);
    final peak = track?.trackPeak;
    if (peak == null || peak <= 0.0) return desired;
    final maxSafe = -20 * math.log(math.min(peak, 1.0)) / math.ln10;
    return math.min(desired, maxSafe);
  }

  /// Linear volume factor derived from the current track's gain.
  double get _gainFactor => math.pow(10, _gainDb(currentTrack) / 20).toDouble();

  /// Apply the user volume multiplied by the ReplayGain factor.
  Future<void> _applyEffectiveVolume() async {
    await _player.setVolume(_userVolume * _gainFactor);
  }

  Future<TrackInfo?> fetchTrackInfo(String trackId) async {
    return BridgeService.instance.getTrackInfo(trackId);
  }

  // ---------------------------------------------------------------------------
  // Engine
  // ---------------------------------------------------------------------------

  Future<void> _handleCompleted(int emittedGeneration) async {
    await _actionLock.synchronized(() async {
      if (emittedGeneration != _sourceGeneration) return;
      if (_previewRestore != null) {
        await _restoreAfterPreview();
        return;
      }
      final q = queue.value;
      if (q.items.isEmpty) return;
      if (_loadedTrackId != q.currentTrack?.id) return;

      _scrobbleIfNeeded(q.currentTrack);

      switch (loopMode.value) {
        case LoopMode.one:
          _beginTrack(q.currentTrack!);
          await _player.seek(Duration.zero);
          _startPlayback();
          return;
        case LoopMode.all:
          final next = (q.currentIndex + 1) % q.items.length;
          await _advanceTo(next);
          return;
        case LoopMode.off:
          final next = q.currentIndex + 1;
          if (next >= q.items.length) {
            await _finish();
          } else {
            await _advanceTo(next);
          }
          return;
      }
    });
  }

  Future<void> _advanceTo(int index) async {
    if (queue.value.items.isEmpty) {
      await _finish();
      return;
    }
    for (var i = index; i < queue.value.items.length; i++) {
      queue.value = QueueState(items: queue.value.items, currentIndex: i);
      if (await _loadTrackAt(i)) return;
    }
    await _finish();
  }

  Future<bool> _loadTrackAt(int index, {bool autoPlay = true}) async {
    final items = queue.value.items;
    if (index < 0 || index >= items.length) return false;

    var item = items[index];
    _clearStreamInfo();
    if (item.source == null ||
        !_sourceMatchesBitrate(item.track, item.source!)) {
      final cache = await _resolveSource(item.track);
      if (cache == null) return false;
      item = item.copyWith(source: cache);
      _attachSource(item.track.id, cache);
    }

    // Keep the current play intent while loading: broadcasting `playing: false`
    // during an automatic track change makes audio_service drop the Android
    // foreground service, and Android 12+ then refuses to restart it from the
    // background (freezing playback until the app is reopened).
    playerState.value = PlayerState(
      playerState.value.playing,
      ProcessingState.loading,
    );
    if (kIsWeb) {
      // Workaround for ryanheise/just_audio#1596: just_audio_web caches
      // decoded source players under the root playlist's fixed id (''), so a
      // setAudioSource() over a live player resolves back to the previous
      // track's source and the <audio> element replays it. stop() deactivates
      // the platform player so the next load gets a fresh, empty cache.
      await _player.stop();
    }
    await _player.setAudioSource(_buildSource(item.track, item.source!));
    await _applyEffectiveVolume();
    _loadedTrackId = item.track.id;
    _sourceGeneration++;
    _beginTrack(item.track);
    if (autoPlay) {
      _startPlayback();
    }
    _scheduleProbe(item.track, item.source!);
    unawaited(_prefetchWindow());
    return true;
  }

  Future<SourceCache?> _resolveSource(TrackInfo track) {
    final bitrate = SettingsManager.preferredBitrate.value;
    final key = (trackId: track.id, bitrate: bitrate);
    final inflight = _inflight[key];
    if (inflight != null) return inflight;
    final future = _fetchSource(track, key, bitrate);
    _inflight[key] = future;
    return future;
  }

  Future<SourceCache?> _fetchSource(
    TrackInfo track,
    ({String trackId, String bitrate}) key,
    String bitrate,
  ) async {
    try {
      final result = await BridgeService.instance.playTrack(
        track.id,
        track: track,
        bitrate: bitrate,
      );
      _inflight.remove(key);
      if (result.error != null) {
        _notifyPlaybackError(result.error!);
        return null;
      }
      return SourceCache(result.filePath, result.headers, bitrate: bitrate);
    } catch (e) {
      _inflight.remove(key);
      _notifyPlaybackError(e.toString());
      return null;
    }
  }

  bool _sourceMatchesBitrate(TrackInfo track, SourceCache source) {
    if (track.source == 'preview' ||
        track.sourceType == 'preview' ||
        track.source == 'external' ||
        track.sourceType == 'external') {
      return true;
    }
    if (!isUrl(source.filePath)) return true;
    return source.bitrate == SettingsManager.preferredBitrate.value;
  }

  void _invalidateStaleSources() {
    final q = queue.value;
    var queueChanged = false;
    final items = <QueueItem>[];
    for (final item in q.items) {
      final source = item.source;
      if (source != null && !_sourceMatchesBitrate(item.track, source)) {
        items.add(QueueItem(track: item.track));
        queueChanged = true;
      } else {
        items.add(item);
      }
    }
    if (queueChanged) {
      queue.value = QueueState(items: items, currentIndex: q.currentIndex);
    }

    var orderedChanged = false;
    final ordered = <QueueItem>[];
    for (final item in _orderedItems) {
      final source = item.source;
      if (source != null && !_sourceMatchesBitrate(item.track, source)) {
        ordered.add(QueueItem(track: item.track));
        orderedChanged = true;
      } else {
        ordered.add(item);
      }
    }
    if (orderedChanged) {
      _orderedItems = ordered;
    }
    if (queueChanged || orderedChanged) {
      unawaited(_prefetchWindow());
    }
  }

  void _notifyPlaybackError(String message) {
    final context = navigatorKey.currentContext;
    if (context == null) return;
    AppSnackBar.show(context, message, type: SnackType.error);
  }

  void _attachSource(String trackId, SourceCache cache) {
    final q = queue.value;
    var changed = false;
    final newItems = List<QueueItem>.of(q.items);
    for (var i = 0; i < newItems.length; i++) {
      final item = newItems[i];
      if (item.track.id == trackId &&
          _sourceMatchesBitrate(item.track, cache) &&
          (item.source == null ||
              !_sourceMatchesBitrate(item.track, item.source!))) {
        newItems[i] = item.copyWith(source: cache);
        changed = true;
      }
    }
    if (changed) {
      queue.value = QueueState(items: newItems, currentIndex: q.currentIndex);
    }

    var orderedChanged = false;
    final newOrdered = List<QueueItem>.of(_orderedItems);
    for (var i = 0; i < newOrdered.length; i++) {
      final item = newOrdered[i];
      if (item.track.id == trackId &&
          _sourceMatchesBitrate(item.track, cache) &&
          (item.source == null ||
              !_sourceMatchesBitrate(item.track, item.source!))) {
        newOrdered[i] = item.copyWith(source: cache);
        orderedChanged = true;
      }
    }
    if (orderedChanged) {
      _orderedItems = newOrdered;
    }
  }

  AudioSource _buildSource(TrackInfo track, SourceCache cache) {
    if (isUrl(cache.filePath)) {
      final headers = cache.headers?.fold<Map<String, String>>({}, (m, pair) {
        m[pair[0]] = pair[1];
        return m;
      });
      final uri = Uri.parse(cache.filePath);
      if (uri.path.endsWith('.mpd')) {
        return DashAudioSource(uri, headers: headers, tag: track.id);
      }
      return AudioSource.uri(uri, headers: headers, tag: track.id);
    }
    return AudioSource.file(cache.filePath, tag: track.id);
  }

  void _beginTrack(TrackInfo track) {
    _trackStartTime = DateTime.now();
    _updateNowPlaying(track);
  }

  /// Infer the playback mode from the resolved source before probing. The
  /// probe response may refine it; this only drives the initial loading state.
  StreamMode _modeForSource(TrackInfo track, SourceCache cache) {
    if (track.source == 'preview' || track.sourceType == 'preview') {
      return StreamMode.preview;
    }
    if (track.source == 'external' || track.sourceType == 'external') {
      return StreamMode.external;
    }
    if (isUrl(cache.filePath)) {
      return Uri.parse(cache.filePath).path.endsWith('.mpd')
          ? StreamMode.transcode
          : StreamMode.direct;
    }
    return StreamMode.local;
  }

  /// Probe the resolved source without blocking playback. A stale probe is
  /// dropped when the track changes before it finishes.
  void _scheduleProbe(TrackInfo track, SourceCache cache) {
    final generation = ++_probeGeneration;
    final fallbackMode = _modeForSource(track, cache);
    streamInfo.value = StreamInfo.probing(fallbackMode);

    unawaited(() async {
      StreamProbeResult result;
      try {
        result = await BridgeService.instance
            .probeStream(track.id, track: track, bitrate: cache.bitrate)
            .timeout(const Duration(seconds: 30));
      } catch (_) {
        result = const StreamProbeResult(error: 'Probe timed out');
      }
      if (generation != _probeGeneration) return;
      streamInfo.value = result.toStreamInfo(fallbackMode: fallbackMode);
    }());
  }

  void _clearStreamInfo() {
    _probeGeneration++;
    streamInfo.value = null;
  }

  void _updateNowPlaying(TrackInfo track) {
    if (track.source == 'preview' || track.source == 'external') return;
    final userId = SettingsManager.currentUser.value?.id ?? '';
    if (userId.isEmpty) return;
    BridgeService.instance.updateNowPlaying(userId, track.id);
  }

  bool _hasReachedThreshold(TrackInfo track) {
    if (_trackStartTime == null) return false;
    if (track.durationSecs == null || track.durationSecs! <= 0) return false;
    final elapsed = DateTime.now().difference(_trackStartTime!).inSeconds;
    final threshold = (track.durationSecs! * 0.8).toInt();
    return elapsed >= threshold;
  }

  void _scrobbleIfNeeded(TrackInfo? track) {
    if (track == null) return;
    if (track.source == 'preview' || track.source == 'external') return;
    if (!_hasReachedThreshold(track)) return;
    final userId = SettingsManager.currentUser.value?.id ?? '';
    if (userId.isEmpty) return;
    BridgeService.instance.reportPlayback(
      userId,
      track.id,
      _trackStartTime!.toUtc().toIso8601String(),
      track.source,
    );
  }

  Future<void> _prefetchWindow() async {
    final q = queue.value;
    if (q.items.isEmpty) return;
    final len = q.items.length;
    final c = q.currentIndex;
    final wrapping = loopMode.value == LoopMode.all;

    final targets = <int>{};
    for (var d = -_prefetchBehind; d <= _prefetchAhead; d++) {
      if (d == 0) continue;
      if (wrapping) {
        targets.add((c + d) % len);
      } else {
        final i = c + d;
        if (i >= 0 && i < len) targets.add(i);
      }
    }

    final futures = <Future<void>>[];
    for (final i in targets) {
      final item = q.items[i];
      if (item.source == null ||
          !_sourceMatchesBitrate(item.track, item.source!)) {
        futures.add(
          _resolveSource(item.track).then((cache) {
            if (cache != null) _attachSource(item.track.id, cache);
          }),
        );
      }
    }
    await Future.wait(futures);
  }

  Future<void> _restoreAfterPreview() async {
    final saved = _previewRestore;
    _previewRestore = null;

    await _player.stop();
    await _player.clearAudioSources();

    if (saved == null || saved.items.isEmpty) {
      await _reset();
      return;
    }

    queue.value = QueueState(items: saved.items, currentIndex: saved.index);
    _loadedTrackId = null;
    final ok = await _loadTrackAt(saved.index, autoPlay: false);
    if (ok && saved.position > Duration.zero) {
      await _player.seek(saved.position);
      position.value = saved.position;
    }
    if (ok && saved.playing) {
      _startPlayback();
    }
  }

  Future<void> _reset() async {
    _clearStreamInfo();
    await _player.stop();
    await _player.clearAudioSources();
    _sourceGeneration++;
    position.value = Duration.zero;
    _previewRestore = null;
    _loadedTrackId = null;
    _orderedItems = const [];
    _inflight.clear();
    playerState.value = PlayerState(false, ProcessingState.idle);
    queue.value = const QueueState();
  }

  static String _loopToSetting(LoopMode mode) {
    return switch (mode) {
      LoopMode.one => 'one',
      LoopMode.all => 'all',
      LoopMode.off => 'off',
    };
  }

  static LoopMode _loopFromSetting(String raw) {
    return switch (raw) {
      'one' => LoopMode.one,
      'all' => LoopMode.all,
      _ => LoopMode.off,
    };
  }

  Future<void> _finish() async {
    await _player.stop();
    playerState.value = PlayerState(false, ProcessingState.idle);
    position.value = Duration.zero;
  }
}

class _PreviewRestore {
  final List<QueueItem> items;
  final int index;
  final Duration position;
  final bool playing;

  const _PreviewRestore({
    required this.items,
    required this.index,
    required this.position,
    required this.playing,
  });
}

class SourceCache {
  final String filePath;
  final List<List<String>>? headers;

  /// The exact transcode bitrate requested when this source was resolved.
  /// `null` or `'lossless'` means the original file was served.
  final String? bitrate;

  const SourceCache(this.filePath, this.headers, {this.bitrate});
}
