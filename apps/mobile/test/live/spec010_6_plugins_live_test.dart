import 'dart:io';
import 'dart:typed_data';

import 'package:botseat_mobile/bridge/api.dart' as ffi;
import 'package:botseat_mobile/bridge/error.dart' as ffi_err;
import 'package:botseat_mobile/bridge/rust_loader.dart';
import 'package:botseat_mobile/bridge/types.dart' as ffi_types;
import 'package:botseat_mobile/live/live_backend_service.dart';
import 'package:botseat_mobile/state/app_state.dart';
import 'package:flutter_test/flutter_test.dart';

/// Real end-to-end acceptance for the Spec 010.6 mobile plugin marketplace
/// (online directory, plugin sources, custom MCP / OpenAPI import, managed
/// catalog, Pipedream / Composio) against an ephemeral PG17 + local
/// `botseat-daemon --role all` started by `scripts/mobile/stage1-server.sh`.
///
/// Runs in the host test VM with the real FFI dylib; skipped unless
/// `STAGE1_SERVER_URL` is provided (env var or `--dart-define`).
void main() {
  TestWidgetsFlutterBinding.ensureInitialized();

  const serverUrl = String.fromEnvironment('STAGE1_SERVER_URL');
  final effectiveServer = serverUrl.isNotEmpty ? serverUrl : (Platform.environment['STAGE1_SERVER_URL'] ?? '');
  const username = String.fromEnvironment('STAGE1_USERNAME', defaultValue: 'stage1_owner');
  const password = String.fromEnvironment('STAGE1_PASSWORD', defaultValue: 'Stage1Pass!2026');

  test('Spec 010.6 live E2E: sources CRUD, MCP/OpenAPI import, online directory, managed catalog', () async {
    final tempDir = await Directory.systemTemp.createTemp('botseat_spec0106_live_e2e_');
    final controller = AppController(
      seed: AppSeed.empty(),
      signedIn: false,
      connectionMode: ConnectionMode.liveBackend,
    );
    final live = LiveBackendService(controller: controller);
    LiveBackendService.attach(controller, live);
    addTearDown(() async {
      await live.stopLiveStreams();
      live.dispose();
      controller.dispose();
      if (tempDir.existsSync()) await tempDir.delete(recursive: true);
    });

    await BotSeatRustLoader.bootstrapCore(
      customDataDir: tempDir.path,
      customMasterKey: Uint8List.fromList(List<int>.filled(32, 0x6C)),
      customRawHardwareId: 'spec0106-e2e-macos-hw-001',
    );
    final session = await ffi.signIn(
      req: ffi_types.SignInRequest(
        serverUrl: effectiveServer,
        username: username,
        password: password,
        spaceKind: ffi_types.MobileSpaceKind.personal,
      ),
    );
    expect(session.hasToken, isTrue);
    await live.onSignedIn(session);

    final runId = DateTime.now().millisecondsSinceEpoch.toRadixString(36);

    // 1. Plugin sources CRUD (`/plugin-sources`, listed via `/plugin-management`).
    final before = await live.fetchPluginSources();
    await live.createPluginSource(name: 'E2E 团队插件源 $runId', url: 'https://plugins.example.com/index.json');
    final created = controller.pluginSources.firstWhere((s) => s.name == 'E2E 团队插件源 $runId');
    expect(controller.pluginSources, hasLength(before.length + 1));
    expect(created.enabled, isTrue);
    await live.togglePluginSource(created, false);
    expect(controller.pluginSources.firstWhere((s) => s.id == created.id).enabled, isFalse);
    await live.deletePluginSource(created.id);
    expect(controller.pluginSources.any((s) => s.id == created.id), isFalse);
    // ignore: avoid_print
    print('[E2E 010.6] Step 1 PASS: plugin source create/toggle/delete');

    // 2. Custom MCP import (`rawJson` + `confirmStdioExecution`) shows up as a third-party plugin.
    await live.importCustomMcp('{"mcpServers": {"e2e-kb-$runId": {"url": "https://mcp.example.com/sse"}}}');
    final mcp = controller.plugins.where((p) => p.id.contains('e2e-kb-$runId')).toList();
    expect(mcp, isNotEmpty, reason: 'plugins=${controller.plugins.map((p) => p.id).toList()}');
    expect(mcp.first.isThirdParty, isTrue);
    expect(mcp.first.state, isNot(PluginConnectionState.notInstalled));
    // ignore: avoid_print
    print('[E2E 010.6] Step 2 PASS: custom MCP imported as ${mcp.first.id} (source=${mcp.first.source})');

    // 2b. Bottom-bar custom MCP path (`LivePluginsGateway.addCustomMcp`) and a gateway refresh
    //     must keep third-party metadata produced by the shared card parser.
    await live.plugins.addCustomMcp('{"mcpServers": {"e2e-gw-$runId": {"url": "https://mcp.example.com/sse"}}}');
    final gw = controller.plugins.where((p) => p.id.contains('e2e-gw-$runId')).toList();
    expect(gw, isNotEmpty, reason: 'plugins=${controller.plugins.map((p) => p.id).toList()}');
    expect(gw.first.isThirdParty, isTrue);
    expect(controller.plugins.firstWhere((p) => p.id == mcp.first.id).isThirdParty, isTrue);
    // ignore: avoid_print
    print('[E2E 010.6] Step 2b PASS: gateway custom MCP ${gw.first.id}; third-party flags survive gateway refresh');

    // 3. OpenAPI import (`specText` + typed auth).
    const spec = '''
openapi: 3.0.3
info:
  title: E2E Orders
  version: 1.0.0
servers:
  - url: https://api.example.com
paths:
  /orders:
    get:
      operationId: listOrders
      summary: List orders
      responses:
        '200':
          description: OK
''';
    final countBefore = controller.plugins.length;
    await live.importOpenApi(
      name: 'E2E Orders $runId',
      spec: spec,
      authType: 'bearer',
      secret: 'e2e-token',
    );
    expect(controller.plugins.length, greaterThan(countBefore));
    final openApi = controller.plugins.firstWhere((p) => p.name.en.contains('E2E Orders $runId'));
    expect(openApi.isThirdParty, isTrue);
    // ignore: avoid_print
    print('[E2E 010.6] Step 3 PASS: OpenAPI connector ${openApi.id} installed');

    // 4. Managed catalog config + Pipedream / Composio connect routes reject missing credentials.
    final cfg = await live.fetchManagedCatalogConfig();
    expect(cfg.containsKey('pipedream') && cfg.containsKey('composio'), isTrue, reason: '$cfg');
    try {
      await live.connectPipedream(appSlug: 'slack');
      fail('Pipedream connect without credentials must fail');
    } on ffi_err.MobileError catch (err) {
      expect(err.httpStatus, 400, reason: 'code=${err.code} msg=${err.userMessageEn}');
    }
    try {
      await live.connectComposio(mode: 'personal_mcp');
      fail('Composio connect without API key must fail');
    } on ffi_err.MobileError catch (err) {
      expect(err.httpStatus, 400, reason: 'code=${err.code} msg=${err.userMessageEn}');
    }
    // Credentials entered in the sheet are saved before connecting (connect itself needs the real
    // provider, so it may fail here), and the saved status is reported back for the sheet notice.
    try {
      await live.connectPipedream(
        appSlug: 'slack',
        projectId: 'proj_e2e_$runId',
        clientId: 'client_e2e',
        clientSecret: 'secret_e2e',
      );
    } on ffi_err.MobileError catch (err) {
      expect(err.httpStatus, isNot(404), reason: 'code=${err.code}');
    }
    try {
      await live.connectComposio(mode: 'personal_mcp', apiKey: 'comp_e2e_$runId');
    } on ffi_err.MobileError catch (err) {
      expect(err.httpStatus, isNot(404), reason: 'code=${err.code}');
    }
    final saved = await live.fetchManagedCatalogConfig();
    expect((saved['pipedream'] as Map)['configured'], isTrue, reason: '$saved');
    expect((saved['pipedream'] as Map)['projectId'], 'proj_e2e_$runId');
    expect((saved['composio'] as Map)['configured'], isTrue, reason: '$saved');
    expect(saved.toString().contains('secret_e2e') || saved.toString().contains('comp_e2e_$runId'), isFalse,
        reason: 'config view must not echo secrets');
    // ignore: avoid_print
    print('[E2E 010.6] Step 4 PASS: managed catalog config read, missing credentials rejected, '
        'entered Pipedream/Composio credentials persisted');

    // 5. Online directory search, detail resolution and one-click install
    //    (public registries; network failures are reported, not hidden).
    ({List<OnlineMarketplaceApp> items, String? nextCursor, bool hasMore})? page;
    try {
      page = await live.searchOnlineDirectory(limit: 24);
    } on ffi_err.MobileError catch (err) {
      expect(err.httpStatus, isNot(404), reason: 'online-directory route missing: ${err.code}');
      // ignore: avoid_print
      print('[E2E 010.6] Step 5 SKIP (upstream unreachable): code=${err.code} status=${err.httpStatus}');
    }
    if (page != null) {
      expect(page.items, isNotEmpty);
      expect(controller.onlineMarketApps, hasLength(page.items.length));
      // ignore: avoid_print
      print('[E2E 010.6] Step 5a PASS: online directory returned ${page.items.length} items '
          '(sources=${page.items.map((a) => a.source).toSet()}), hasMore=${page.hasMore}');
      if (page.hasMore && page.nextCursor != null) {
        final next = await live.searchOnlineDirectory(limit: 24, cursor: page.nextCursor);
        // ignore: avoid_print
        print('[E2E 010.6] Step 5b PASS: next page returned ${next.items.length} items');
      }
      final needsDetail = page.items.where((a) => a.needsDetail).toList();
      if (needsDetail.isNotEmpty) {
        final detail = await live.fetchOnlineDirectoryApp(needsDetail.first.id);
        expect(detail.id, isNotEmpty);
        // ignore: avoid_print
        print(
            '[E2E 010.6] Step 5c PASS: detail ${detail.id} installKind=${detail.installKind} fields=${detail.fields.length}');
      }
      final free = page.items.where((a) => a.installKind == 'remote_free' && !a.installed).toList();
      if (free.isNotEmpty) {
        final app = free.first;
        final before = controller.plugins.length;
        try {
          await live.installOnlineDirectoryApp(app: app, values: const <String, String>{});
          expect(controller.plugins.length, greaterThan(before));
          // ignore: avoid_print
          print('[E2E 010.6] Step 5d PASS: installed ${app.id} -> ${controller.plugins.length - before} new plugin(s)');
        } on ffi_err.MobileError catch (err) {
          // Remote MCP probe depends on the third-party endpoint being reachable.
          expect(err.httpStatus, isNot(404), reason: 'install route missing: ${err.code}');
          expect(err.httpStatus, isNot(422), reason: 'install payload rejected: ${err.code} ${err.userMessageEn}');
          // ignore: avoid_print
          print('[E2E 010.6] Step 5d upstream probe failed for ${app.id}: code=${err.code} status=${err.httpStatus}');
        }
      }
    }
  },
      skip: effectiveServer.isEmpty ? 'Set STAGE1_SERVER_URL (scripts/mobile/stage1-server.sh) to run' : false,
      timeout: const Timeout(Duration(minutes: 3)));
}
