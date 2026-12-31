import '../design_system/enterprise_watermark_overlay.dart';

/// Client-facing effective policy snapshot parsed from Hub `/api/v1/me/effective-policy`.
class MobileEnterprisePolicySnapshot {
  const MobileEnterprisePolicySnapshot({
    this.watermark,
    this.allowFileDownload = true,
    this.allowFileUpload = true,
    this.allowFileShareInternal = true,
    this.allowFileShareExternal = false,
    this.allowClipboardCopy = true,
    this.allowClipboardPaste = true,
    this.allowComputerView = true,
    this.allowComputerControl = true,
    this.allowComputerTakeover = true,
    this.allowComputerVnc = true,
    this.allowHostBrowserEgress = true,
    this.allowMessagePreview = true,
    this.allowLocationSubmission = true,
    this.allowPermanentCredentialGrants = false,
    this.allowVoiceRealtime = true,
    this.allowVoiceGroupCalls = true,
    this.allowVoiceNoteTranscription = true,
  });

  final MobileWatermarkPolicy? watermark;
  final bool allowFileDownload;
  final bool allowFileUpload;
  final bool allowFileShareInternal;
  final bool allowFileShareExternal;
  final bool allowClipboardCopy;
  final bool allowClipboardPaste;
  final bool allowComputerView;
  final bool allowComputerControl;
  final bool allowComputerTakeover;
  final bool allowComputerVnc;
  final bool allowHostBrowserEgress;
  final bool allowMessagePreview;
  final bool allowLocationSubmission;
  final bool allowPermanentCredentialGrants;
  final bool allowVoiceRealtime;
  final bool allowVoiceGroupCalls;
  final bool allowVoiceNoteTranscription;

  static bool _boolOf(Map<String, dynamic>? map, String key, bool fallback) {
    if (map == null) return fallback;
    final val = map[key];
    return val is bool ? val : fallback;
  }

  static Map<String, dynamic>? _mapOf(Map<String, dynamic> root, String key) {
    final val = root[key];
    return val is Map<String, dynamic> ? val : null;
  }

  factory MobileEnterprisePolicySnapshot.fromJson(Map<String, dynamic> json) {
    final wm = _mapOf(json, 'watermark');
    final ft = _mapOf(json, 'fileTransfer');
    final ca = _mapOf(json, 'computerAccess');
    final hb = _mapOf(json, 'hostBridge');
    final notif = _mapOf(json, 'notifications');
    final priv = _mapOf(json, 'privacy');
    final cred = _mapOf(json, 'credentials');
    final voice = _mapOf(json, 'voice');

    return MobileEnterprisePolicySnapshot(
      watermark: wm != null ? MobileWatermarkPolicy.fromJson(wm) : null,
      allowFileDownload: _boolOf(ft, 'allowFileDownload', true),
      allowFileUpload: _boolOf(ft, 'allowFileUpload', true),
      allowFileShareInternal: _boolOf(ft, 'allowFileShareInternal', true),
      allowFileShareExternal: _boolOf(ft, 'allowFileShareExternal', false),
      allowClipboardCopy: _boolOf(ft, 'allowClipboardCopy', true),
      allowClipboardPaste: _boolOf(ft, 'allowClipboardPaste', true),
      allowComputerView: _boolOf(ca, 'allowView', true),
      allowComputerControl: _boolOf(ca, 'allowControl', true),
      allowComputerTakeover: _boolOf(ca, 'allowTakeover', true),
      allowComputerVnc: _boolOf(ca, 'allowVnc', true),
      allowHostBrowserEgress: _boolOf(hb, 'allowBrowserEgress', true),
      allowMessagePreview: _boolOf(notif, 'allowMessagePreview', true),
      allowLocationSubmission: _boolOf(priv, 'allowLocationSubmission', true),
      allowPermanentCredentialGrants: _boolOf(cred, 'allowPermanentGrants', false),
      allowVoiceRealtime: _boolOf(voice, 'allowRealtime', true),
      allowVoiceGroupCalls: _boolOf(voice, 'allowGroupCalls', true),
      allowVoiceNoteTranscription: _boolOf(voice, 'allowNoteTranscription', true),
    );
  }
}
