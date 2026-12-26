import 'package:flutter/services.dart';
import 'package:image_picker/image_picker.dart';

import '../../live/live_backend_service.dart';
import 'chat_attachments.dart';
import 'chat_state.dart';

/// Platform bridge for real local photo/camera/file picking and 16 kHz mono WAV
/// microphone recording on Android (`ComposerMediaBridge.kt`) and iOS (`AppDelegate.swift`).
class ComposerMediaBridge {
  ComposerMediaBridge._();

  static const MethodChannel _channel = MethodChannel('com.botseat.mobile/composer_media');
  static final ImagePicker _picker = ImagePicker();

  static String _inferMimeType(String fileName, String? explicit) {
    final raw = explicit?.trim() ?? '';
    if (raw.isNotEmpty) return raw;
    final lower = fileName.toLowerCase();
    if (lower.endsWith('.jpg') || lower.endsWith('.jpeg')) return 'image/jpeg';
    if (lower.endsWith('.png')) return 'image/png';
    if (lower.endsWith('.webp')) return 'image/webp';
    if (lower.endsWith('.gif')) return 'image/gif';
    if (lower.endsWith('.heic') || lower.endsWith('.heif')) return 'image/heic';
    if (lower.endsWith('.pdf')) return 'application/pdf';
    if (lower.endsWith('.mp4')) return 'video/mp4';
    if (lower.endsWith('.mov')) return 'video/quicktime';
    if (lower.endsWith('.wav')) return 'audio/wav';
    if (lower.endsWith('.mp3')) return 'audio/mpeg';
    if (lower.endsWith('.m4a')) return 'audio/m4a';
    if (lower.endsWith('.txt') || lower.endsWith('.md')) return 'text/plain';
    if (lower.endsWith('.json')) return 'application/json';
    if (lower.endsWith('.csv')) return 'text/csv';
    return 'application/octet-stream';
  }

  /// Opens the native multi-photo gallery and returns real file bytes.
  static Future<List<ComposerAttachment>> pickPhotos() async {
    final picked = await _picker.pickMultiImage();
    if (picked.isEmpty) return const <ComposerAttachment>[];
    final out = <ComposerAttachment>[];
    for (final file in picked) {
      final bytes = await file.readAsBytes();
      if (bytes.isEmpty) continue;
      final name = file.name.trim().isNotEmpty ? file.name.trim() : 'photo.jpg';
      final mime = _inferMimeType(name, file.mimeType);
      out.add(
        ComposerAttachment(
          id: ChatMediaHooks.nextId('photo'),
          name: name,
          kind: ComposerAttachmentKind.photo,
          mimeType: mime,
          byteSize: bytes.length,
          bytes: bytes,
          sizeLabel: formatAttachmentSize(bytes.length),
        ),
      );
    }
    return out;
  }

  /// Opens the native camera and returns the captured photo bytes.
  static Future<ComposerAttachment?> capturePhoto() async {
    final file = await _picker.pickImage(source: ImageSource.camera);
    if (file == null) return null;
    final bytes = await file.readAsBytes();
    if (bytes.isEmpty) return null;
    final name = file.name.trim().isNotEmpty ? file.name.trim() : 'camera.jpg';
    final mime = _inferMimeType(name, file.mimeType);
    return ComposerAttachment(
      id: ChatMediaHooks.nextId('camera'),
      name: name,
      kind: ComposerAttachmentKind.camera,
      mimeType: mime,
      byteSize: bytes.length,
      bytes: bytes,
      sizeLabel: formatAttachmentSize(bytes.length),
    );
  }

  /// Opens the OS document picker (`ACTION_OPEN_DOCUMENT` / `UIDocumentPickerViewController`).
  static Future<List<ComposerAttachment>> pickFiles({
    bool allowMultiple = true,
    int maxBytes = 25 * 1024 * 1024,
  }) async {
    final raw = await _channel.invokeMethod<List<dynamic>>(
      'pickFiles',
      <String, Object?>{
        'allowMultiple': allowMultiple,
        'maxBytes': maxBytes,
      },
    );
    if (raw == null || raw.isEmpty) return const <ComposerAttachment>[];
    final out = <ComposerAttachment>[];
    for (final entry in raw.whereType<Map>()) {
      final bytes = entry['bytes'];
      final data = bytes is Uint8List ? bytes : (bytes is List<int> ? Uint8List.fromList(bytes) : null);
      if (data == null || data.isEmpty) continue;
      final name = (entry['name'] ?? 'file').toString();
      final mime = _inferMimeType(name, entry['mimeType']?.toString());
      final byteSize = (entry['byteSize'] as num?)?.toInt() ?? data.length;
      out.add(
        ComposerAttachment(
          id: ChatMediaHooks.nextId('file'),
          name: name,
          kind: mime.startsWith('image/') ? ComposerAttachmentKind.photo : ComposerAttachmentKind.file,
          mimeType: mime,
          byteSize: byteSize,
          bytes: data,
          sizeLabel: formatAttachmentSize(byteSize),
        ),
      );
    }
    return out;
  }

  static Future<void> startRecording() async {
    await _channel.invokeMethod<bool>('startRecording');
  }

  static Future<double> getAmplitude() async {
    final level = await _channel.invokeMethod<num>('getAmplitude');
    return (level?.toDouble() ?? 0.0).clamp(0.0, 1.0);
  }

  static Future<RecordedVoiceAudio?> stopRecording() async {
    final raw = await _channel.invokeMethod<Map<dynamic, dynamic>>('stopRecording');
    if (raw == null) return null;
    final rawBytes = raw['bytes'];
    final bytes = rawBytes is Uint8List ? rawBytes : (rawBytes is List<int> ? Uint8List.fromList(rawBytes) : null);
    if (bytes == null || bytes.isEmpty) return null;
    final mime = (raw['mimeType'] ?? 'audio/wav').toString();
    final durationMs = (raw['durationMs'] as num?)?.toInt() ?? 0;
    return RecordedVoiceAudio(bytes: bytes, mimeType: mime, durationMs: durationMs);
  }

  static Future<void> cancelRecording() async {
    try {
      await _channel.invokeMethod<bool>('cancelRecording');
    } catch (_) {}
  }

  /// Wires real device pickers/microphone + real [LiveBackendService] endpoints
  /// (cloud storage plugins, asset upload, and speech-to-text).
  static ChatMediaHooks buildLiveHooks(LiveBackendService live, {String? botId}) {
    return ChatMediaHooks(
      isLive: true,
      pickPhotos: pickPhotos,
      capturePhoto: capturePhoto,
      pickFiles: pickFiles,
      startVoiceRecording: startRecording,
      readVoiceAmplitude: getAmplitude,
      stopVoiceRecording: stopRecording,
      cancelVoiceRecording: cancelRecording,
      checkTranscriptionAvailable: live.fetchTranscriptionAvailable,
      transcribeAudio: (audio, locale) => live.transcribeAudio(
        bytes: audio.bytes,
        mimeType: audio.mimeType,
        locale: locale,
      ),
      listStorageConnections: () => live.fetchComposerStorageConnections(botId: botId),
      listStorageRoots: live.listStorageRoots,
      listStorageEntries: (
        connectionId, {
        String? rootId,
        String? parentId,
        String? cursor,
        String? query,
      }) =>
          live.listStorageEntries(
        connectionId,
        rootId: rootId,
        parentId: parentId,
        cursor: cursor,
        query: query,
      ),
      importStorageFiles: (connectionId, items, sourceLabel) => live.importStorageFiles(
        connectionId,
        items,
        sourceLabel: sourceLabel,
      ),
    );
  }
}
