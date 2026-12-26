import 'dart:io';
import 'dart:math';

import 'package:flutter/foundation.dart';
import 'package:flutter/services.dart';
import 'package:flutter_rust_bridge/flutter_rust_bridge_for_generated.dart';

import 'api.dart';
import 'frb_generated.dart';
import 'migration.dart';
import 'types.dart';

const _platformSecurityChannel = MethodChannel('com.botseat.mobile/platform_security');

/// Loads `botseat_mobile_ffi` across iOS (XCFramework static link), Android (`jniLibs/*.so`),
/// and macOS/Linux host environments (used by `flutter test` and desktop Stage 1 harness).
class BotSeatRustLoader {
  static bool _initialized = false;
  static String? _dataDir;

  static String? get dataDir => _dataDir;

  static ExternalLibrary resolveExternalLibrary({String? overridePath}) {
    if (overridePath != null && overridePath.isNotEmpty) {
      return ExternalLibrary.open(overridePath);
    }
    const definePath = String.fromEnvironment('BOTSEAT_MOBILE_FFI_LIB');
    if (definePath.isNotEmpty && File(definePath).existsSync()) {
      return ExternalLibrary.open(definePath);
    }
    final envPath = Platform.environment['BOTSEAT_MOBILE_FFI_LIB'];
    if (envPath != null && envPath.isNotEmpty && File(envPath).existsSync()) {
      return ExternalLibrary.open(envPath);
    }
    if (Platform.isIOS) {
      return ExternalLibrary.process(iKnowHowToUseIt: true);
    }
    if (Platform.isAndroid) {
      return ExternalLibrary.open('libbotseat_mobile_ffi.so');
    }
    final libName = Platform.isMacOS ? 'libbotseat_mobile_ffi.dylib' : 'libbotseat_mobile_ffi.so';
    final candidates = <String>[
      '../../target/debug/$libName',
      '../../target/release/$libName',
      'target/debug/$libName',
      'target/release/$libName',
      '${Directory.current.path}/../../target/debug/$libName',
      '${Directory.current.path}/../../target/release/$libName',
    ];
    for (final c in candidates) {
      if (File(c).existsSync()) {
        return ExternalLibrary.open(File(c).absolute.path);
      }
    }
    return ExternalLibrary.open(libName);
  }

  static Future<void> ensureInitialized({String? overridePath}) async {
    if (_initialized) return;
    await RustLib.init(externalLibrary: resolveExternalLibrary(overridePath: overridePath));
    _initialized = true;
  }

  /// Obtain hardware-backed 32-byte master key from Keychain/Keystore on mobile.
  /// On iOS/Android, failure is fatal — NEVER fall back to an ephemeral unpersisted key!
  static Future<Uint8List> getOrCreateMasterKey() async {
    if (Platform.isIOS || Platform.isAndroid) {
      final raw = await _platformSecurityChannel.invokeMethod<Uint8List>('getOrCreateMasterKey');
      if (raw == null || raw.length != 32 || raw.every((b) => b == 0)) {
        throw StateError(
          'Hardware Keychain/Keystore failed to return a valid 32-byte master key.',
        );
      }
      return raw;
    }
    final rng = Random.secure();
    final key = Uint8List.fromList(List<int>.generate(32, (_) => rng.nextInt(256)));
    if (key.every((b) => b == 0)) key[0] = 1;
    return key;
  }

  static Future<String?> getRawHardwareId() async {
    if (Platform.isIOS || Platform.isAndroid) {
      final id = await _platformSecurityChannel.invokeMethod<String>('getRawHardwareId');
      if (id != null && id.trim().isNotEmpty) return id.trim();
    }
    return null;
  }

  /// Resolve the app-private support directory via native platform channel on iOS/Android,
  /// or standard user data path on desktop hosts.
  static Future<String> getAppSupportDir() async {
    if (Platform.isIOS || Platform.isAndroid) {
      final dir = await _platformSecurityChannel.invokeMethod<String>('getAppSupportDir');
      if (dir == null || dir.trim().isEmpty) {
        throw StateError('Native platform channel failed to return app support directory.');
      }
      return dir.trim();
    }
    final home = Platform.environment['HOME'];
    final base = (home != null && home.isNotEmpty)
        ? (Platform.isMacOS
            ? '$home/Library/Application Support/dev.botseat.mobile'
            : '$home/.local/share/dev.botseat.mobile')
        : '${Directory.systemTemp.path}/botseat-mobile';
    final directory = Directory(base);
    if (!directory.existsSync()) {
      directory.createSync(recursive: true);
    }
    return directory.path;
  }

  /// Run one-shot idempotent legacy store migration via native bridges on mobile.
  /// Always invokes Rust Core once even on clean installs so the `migration-*-v1` marker is
  /// committed and subsequent cold starts skip scanning Keychain or legacy SharedPreferences.
  static Future<MigrationReport?> runLegacyMigrationIfSupported() async {
    if (Platform.isAndroid) {
      final map = await _platformSecurityChannel
          .invokeMapMethod<String, dynamic>('exportLegacyAndroidStores');
      final sessions = Map<String, String>.from(map?['sessionsEntries'] as Map? ?? const {});
      final drafts = Map<String, String>.from(map?['draftsEntries'] as Map? ?? const {});
      final outbox = Map<String, String>.from(map?['outboxEntries'] as Map? ?? const {});
      return migrateLegacyAndroid(
        payload: LegacyAndroidMigrationPayload(
          sessionsEntries: sessions,
          draftsEntries: drafts,
          outboxEntries: outbox,
        ),
      );
    }
    if (Platform.isIOS) {
      final map =
          await _platformSecurityChannel.invokeMapMethod<String, dynamic>('exportLegacyIosStores');
      final sessionsRaw = (map?['sessions'] as List? ?? const []).cast<Map>();
      final storesRaw = (map?['diskStores'] as List? ?? const []).cast<Map>();
      final npRaw = Map<String, dynamic>.from(map?['networkProvider'] as Map? ?? const {});
      return migrateLegacyIos(
        payload: LegacyIosMigrationPayload(
          activePartitionHash: map?['activePartitionHash'] as String?,
          sessions: sessionsRaw
              .map(
                (m) => LegacyIosSessionEntry(
                  accountKey: (m['accountKey'] as String?) ?? '',
                  serverUrl: (m['serverUrl'] as String?) ?? '',
                  token: m['token'] as String?,
                  userId: m['userId'] as String?,
                  username: m['username'] as String?,
                  spaceKind: (m['spaceKind'] as String?) ?? 'personal',
                  enterpriseId: m['enterpriseId'] as String?,
                  enterpriseName: m['enterpriseName'] as String?,
                  partitionHash: m['partitionHash'] as String?,
                ),
              )
              .toList(),
          diskStores: storesRaw
              .map(
                (m) => LegacyIosDiskStoreEntry(
                  scopeHint: (m['scopeHint'] as String?) ?? '',
                  savedStateJson: (m['savedStateJson'] as String?) ?? '{}',
                  attachmentsDir: m['attachmentsDir'] as String?,
                ),
              )
              .toList(),
          networkProvider: LegacyIosNetworkProviderKeychain(
            machineId: npRaw['machineId'] as String?,
            credentials: Map<String, String>.from(npRaw['credentials'] as Map? ?? const {}),
            consents: Map<String, String>.from(npRaw['consents'] as Map? ?? const {}),
          ),
        ),
      );
    }
    return null;
  }

  /// Full cold-start initialization: loads Rust library, obtains hardware master key,
  /// runs idempotent legacy migration BEFORE deriving a fresh machineId on mobile,
  /// and returns the final post-migration handshake.
  static Future<MobileHandshake> bootstrapCore({
    String? customDataDir,
    Uint8List? customMasterKey,
    String? customRawHardwareId,
    String? overrideLibPath,
  }) async {
    await ensureInitialized(overridePath: overrideLibPath);
    final dirPath = customDataDir ?? await getAppSupportDir();
    _dataDir = dirPath;
    final masterKey = customMasterKey ?? await getOrCreateMasterKey();
    final rawHw = customRawHardwareId ?? await getRawHardwareId();
    final platform = Platform.isIOS
        ? 'ios'
        : Platform.isAndroid
            ? 'android'
            : 'macos';

    final isMobile = !kIsWeb && (Platform.isIOS || Platform.isAndroid);
    var handshake = await mobileInit(
      config: MobileInitConfig(
        dataDir: dirPath,
        masterKey: masterKey,
        platform: platform,
        clientVersion: '1.0.0',
        rawHardwareId: isMobile ? null : rawHw,
      ),
    );

    if (isMobile) {
      try {
        await runLegacyMigrationIfSupported();
      } catch (err) {
        debugPrint('[BotSeatRustLoader] Legacy migration skipped/failed: $err');
      }
      handshake = await mobileInit(
        config: MobileInitConfig(
          dataDir: dirPath,
          masterKey: masterKey,
          platform: platform,
          clientVersion: '1.0.0',
          rawHardwareId: rawHw,
        ),
      );
    }
    return handshake;
  }
}
