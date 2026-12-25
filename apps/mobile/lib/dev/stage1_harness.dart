import 'dart:async';

// ignore: deprecated_member_use
import 'package:flutter/material.dart';

import '../bridge/api.dart';
import '../bridge/rust_loader.dart';
import '../bridge/types.dart';

/// Debug-only Stage 1 integration harness (`tasks.md` 1.5).
/// Verifies Rust Core cold-start handshake, StreamSink heartbeat, login, bootstrap,
/// SSE subscription, optimistic offline outbox enqueue, and server delivery reconciliation.
class Stage1HarnessPage extends StatefulWidget {
  const Stage1HarnessPage({super.key});

  @override
  State<Stage1HarnessPage> createState() => _Stage1HarnessPageState();
}

class _Stage1HarnessPageState extends State<Stage1HarnessPage> {
  final _serverCtrl = TextEditingController(text: 'http://127.0.0.1:18791');
  final _userCtrl = TextEditingController(text: 'stage1_owner');
  final _passCtrl = TextEditingController(text: 'Stage1Pass!2026');
  final _channelCtrl = TextEditingController();
  final _msgCtrl = TextEditingController(text: 'Hello from Flutter Stage 1');

  MobileHandshake? _handshake;
  HeartbeatEvent? _lastHeartbeat;
  BootstrapSnapshot? _bootstrap;
  List<OutboxMessageEntry> _outbox = const [];
  final List<String> _logs = <String>[];

  StreamSubscription<HeartbeatEvent>? _hbSub;
  StreamSubscription<ProjectionDelta>? _projSub;
  StreamSubscription<ChannelFeedDelta>? _feedSub;
  bool _busy = false;

  @override
  void initState() {
    super.initState();
    _initCore();
  }

  @override
  void dispose() {
    _hbSub?.cancel();
    _projSub?.cancel();
    _feedSub?.cancel();
    _serverCtrl.dispose();
    _userCtrl.dispose();
    _passCtrl.dispose();
    _channelCtrl.dispose();
    _msgCtrl.dispose();
    super.dispose();
  }

  void _log(String line) {
    if (!mounted) return;
    setState(() {
      _logs.insert(0, '[${DateTime.now().toIso8601String().substring(11, 19)}] $line');
      if (_logs.length > 80) _logs.removeLast();
    });
  }

  Future<void> _initCore() async {
    try {
      final hs = await BotSeatRustLoader.bootstrapCore();
      if (!mounted) return;
      setState(() => _handshake = hs);
      _log('Rust Core ready: v${hs.coreVersion} proto=${hs.protocolVersion} plat=${hs.platform}');
      _hbSub = subscribeHeartbeat(intervalMs: BigInt.from(1000), maxTicks: 0).listen((ev) {
        if (!mounted) return;
        setState(() => _lastHeartbeat = ev);
      });
    } catch (e) {
      _log('Init error: $e');
    }
  }

  Future<void> _runBusy(String label, Future<void> Function() action) async {
    if (_busy) return;
    setState(() => _busy = true);
    try {
      await action();
    } catch (e) {
      _log('$label failed: $e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  String _short(String s, [int n = 8]) => s.length <= n ? s : s.substring(0, n);

  Future<void> _doSignInAndBootstrap() => _runBusy('Login+Bootstrap', () async {
        final session = await signIn(
          req: SignInRequest(
            serverUrl: _serverCtrl.text.trim(),
            username: _userCtrl.text.trim(),
            password: _passCtrl.text,
            spaceKind: MobileSpaceKind.personal,
          ),
        );
        _log('Signed in: partition=${_short(session.spacePartitionKey, 12)}...');
        final snap = await bootstrapActiveSpace();
        if (!mounted) return;
        setState(() {
          _bootstrap = snap;
          if (_channelCtrl.text.isEmpty && snap.channels.isNotEmpty) {
            _channelCtrl.text = snap.channels.first.id;
          }
        });
        _log('Bootstrap OK: cursor=${snap.cursor} bots=${snap.botCount} chs=${snap.channelCount}');
        await _refreshOutbox();
      });

  Future<void> _doStartSync() => _runBusy('StartSync', () async {
        await _projSub?.cancel();
        _projSub = subscribeProjections().listen((delta) {
          _log('Projection: state=${delta.syncState.name} cursor=${delta.cursor} topic=${delta.topic}');
        });
        final ch = _channelCtrl.text.trim();
        if (ch.isNotEmpty) {
          await _feedSub?.cancel();
          _feedSub = subscribeChannelMessages(channelId: ch).listen((delta) {
            _log(
              'Feed(${_short(delta.channelId)}): topic=${delta.topic} status=${delta.outboxStatus?.name} seq=${delta.sequence}',
            );
          });
        }
        await startSync();
        _log('SSE/Long-Poll sync started');
      });

  Future<void> _doSend({required bool immediate}) => _runBusy('Send', () async {
        final ch = _channelCtrl.text.trim();
        final entry = await sendMessageOptimistic(
          req: SendMessageRequest(
            channelId: ch,
            content: _msgCtrl.text,
            attachmentRefs: const [],
          ),
          attemptImmediateSend: immediate,
        );
        _log('Outbox ${_short(entry.clientId)}: status=${entry.status.name} seq=${entry.serverSequence}');
        await _refreshOutbox();
      });

  Future<void> _doFlush() => _runBusy('FlushOutbox', () async {
        final items = await flushOutbox();
        _log('Flushed ${items.length} outbox item(s)');
        await _refreshOutbox();
      });

  Future<void> _refreshOutbox() async {
    final items = await listOutbox();
    if (!mounted) return;
    setState(() => _outbox = items);
  }

  @override
  Widget build(BuildContext context) {
    final hs = _handshake;
    final hb = _lastHeartbeat;
    return Scaffold(
      appBar: AppBar(title: const Text('BotSeat Stage 1 FFI Harness')),
      body: ListView(
        padding: const EdgeInsets.all(14),
        children: [
          Card(
            child: Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    hs == null
                        ? 'Rust Core: Initializing...'
                        : 'Rust Core v${hs.coreVersion} (proto ${hs.protocolVersion}, ${hs.platform})',
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(height: 4),
                  Text('Heartbeat: ${hb == null ? "waiting..." : "#${hb.seq} @ ${hb.timestampMs}"}'),
                  if (_bootstrap != null)
                    Text('Bootstrap cursor=${_bootstrap!.cursor} · channels=${_bootstrap!.channelCount}'),
                ],
              ),
            ),
          ),
          const SizedBox(height: 10),
          TextField(
            controller: _serverCtrl,
            decoration: const InputDecoration(labelText: 'Server URL', border: OutlineInputBorder()),
          ),
          const SizedBox(height: 8),
          Row(
            children: [
              Expanded(
                child: TextField(
                  controller: _userCtrl,
                  decoration: const InputDecoration(labelText: 'Username', border: OutlineInputBorder()),
                ),
              ),
              const SizedBox(width: 8),
              Expanded(
                child: TextField(
                  controller: _passCtrl,
                  obscureText: true,
                  decoration: const InputDecoration(labelText: 'Password', border: OutlineInputBorder()),
                ),
              ),
            ],
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _channelCtrl,
            decoration: const InputDecoration(labelText: 'Channel ID', border: OutlineInputBorder()),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _msgCtrl,
            decoration: const InputDecoration(labelText: 'Message Content', border: OutlineInputBorder()),
          ),
          const SizedBox(height: 10),
          Wrap(
            spacing: 8,
            runSpacing: 8,
            children: [
              FilledButton(
                onPressed: _busy ? null : _doSignInAndBootstrap,
                child: const Text('Login + Bootstrap'),
              ),
              OutlinedButton(
                onPressed: _busy ? null : _doStartSync,
                child: const Text('Start SSE Sync'),
              ),
              OutlinedButton(
                onPressed: _busy ? null : () => _doSend(immediate: true),
                child: const Text('Send Now'),
              ),
              OutlinedButton(
                onPressed: _busy ? null : () => _doSend(immediate: false),
                child: const Text('Queue Offline'),
              ),
              OutlinedButton(
                onPressed: _busy ? null : _doFlush,
                child: const Text('Flush Outbox'),
              ),
            ],
          ),
          const SizedBox(height: 12),
          Text('Outbox (${_outbox.length})', style: const TextStyle(fontWeight: FontWeight.w600)),
          for (final item in _outbox)
            ListTile(
              dense: true,
              title: Text(item.content),
              subtitle: Text('${item.clientId} · ${item.status.name} · seq=${item.serverSequence ?? "-"}'),
            ),
          const Divider(),
          const Text('Event Log', style: TextStyle(fontWeight: FontWeight.w600)),
          for (final line in _logs)
            Text(line, style: const TextStyle(fontFamily: 'monospace', fontSize: 11.5)),
        ],
      ),
    );
  }
}
