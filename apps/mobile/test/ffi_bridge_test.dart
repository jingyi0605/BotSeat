import 'dart:io';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart';
import 'package:botseat_mobile/bridge/rust_loader.dart';
import 'package:botseat_mobile/bridge/types.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  late Directory tempDir;

  setUpAll(() async {
    tempDir = await Directory.systemTemp.createTemp('botseat_mobile_ffi_test_');
    await BotSeatRustLoader.bootstrapCore(
      customDataDir: tempDir.path,
      customMasterKey: Uint8List.fromList(List<int>.filled(32, 0x42)),
    );
  });

  tearDownAll(() async {
    if (tempDir.existsSync()) {
      await tempDir.delete(recursive: true);
    }
  });

  test('async FFI handshake and StreamSink heartbeat work end-to-end', () async {
    final hs = await mobileHandshake();
    expect(hs.coreVersion, isNotEmpty);
    expect(hs.protocolVersion, 2);

    final ticks = await subscribeHeartbeat(
      intervalMs: BigInt.from(50),
      maxTicks: 3,
    ).toList();
    expect(ticks.length, 3);
    expect(ticks.map((e) => e.seq).toList(), [BigInt.from(1), BigInt.from(2), BigInt.from(3)]);
  });

  test('cross-platform machineId and partition key fixed vectors match contract', () {
    expect(
      deriveMobileHardwareFingerprint(platform: 'android', rawHardwareId: '9774d56d682e549c'),
      'fcc457f07aa98df3b4173ff82a87112036b3899462bfcab374068750c2f778ae',
    );
    expect(
      deriveMobileMachineId(platform: 'android', rawHardwareId: '9774d56d682e549c'),
      'eba99b06-b59e-5338-b49a-7ddb2b07a55b',
    );
    expect(
      deriveMobileHardwareFingerprint(
        platform: 'ios',
        rawHardwareId: 'A1B2C3D4-E5F6-47A8-9B0C-1234567890AB',
      ),
      '23cf8cff1b781ce83e999db51c4fed6c92a6b59dbb244515d32a22eb26500a81',
    );
    expect(
      deriveMobileMachineId(
        platform: 'ios',
        rawHardwareId: 'A1B2C3D4-E5F6-47A8-9B0C-1234567890AB',
      ),
      '99add0ee-38b6-5d10-b3b8-ea90cff6b9ee',
    );

    final coreHash = computePartitionKeySha256(
      spaceKind: MobileSpaceKind.personal,
      serverUrl: 'HTTPS://Home.BotSeat.Dev:443/api',
    );
    final ktHash = computeLegacyKotlinPartitionSha256(
      spaceKind: MobileSpaceKind.personal,
      serverUrl: 'HTTPS://Home.BotSeat.Dev:443/api',
    );
    expect(coreHash.length, 64);
    expect(coreHash, ktHash);
  });
}
