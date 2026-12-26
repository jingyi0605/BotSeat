import 'dart:convert';
import 'dart:math' as math;

import 'package:flutter/widgets.dart';

import '../../design_system/design_system.dart';
import '../../l10n/app_strings.dart';
import 'markdown_view.dart';

/// Strips trailing commas before `}` or `]` outside JSON string literals,
/// mirroring `strip_trailing_commas` in `crates/botseat-core/src/chat/rich_content.rs`.
String stripTrailingCommas(String raw) {
  final out = StringBuffer();
  var inString = false;
  var escaped = false;
  for (var i = 0; i < raw.length; i++) {
    final ch = raw[i];
    if (inString) {
      out.write(ch);
      if (escaped) {
        escaped = false;
      } else if (ch == r'\') {
        escaped = true;
      } else if (ch == '"') {
        inString = false;
      }
      continue;
    }
    if (ch == '"') {
      inString = true;
      out.write(ch);
      continue;
    }
    if (ch == ',') {
      var j = i + 1;
      while (j < raw.length && (raw[j] == ' ' || raw[j] == '\t' || raw[j] == '\n' || raw[j] == '\r')) {
        j++;
      }
      if (j < raw.length && (raw[j] == '}' || raw[j] == ']')) {
        continue;
      }
    }
    out.write(ch);
  }
  return out.toString();
}

/// Decodes relaxed Spec 016 JSON (tolerates trailing commas).
Object? decodeRelaxedJson(String source) {
  final trimmed = source.trim();
  if (trimmed.isEmpty) return null;
  try {
    return jsonDecode(trimmed);
  } catch (_) {
    try {
      return jsonDecode(stripTrailingCommas(trimmed));
    } catch (_) {
      return null;
    }
  }
}

/// Categorical palette aligned with desktop `DEFAULT_CHART_PALETTE`.
List<Color> _chartPalette(BotSeatThemeData theme) {
  final accent = theme.accent.accent == AccentColor.black
      ? (theme.isDark ? const Color(0xFF60A5FA) : const Color(0xFF3B82F6))
      : theme.accent.color;
  return <Color>[
    accent,
    const Color(0xFF10B981),
    const Color(0xFFF59E0B),
    const Color(0xFF8B5CF6),
    const Color(0xFFEC4899),
    const Color(0xFF06B6D4),
  ];
}

String _formatNumber(double value, {String? unit}) {
  String s;
  if (value == value.roundToDouble()) {
    s = value.toInt().toString();
  } else if (value.abs() >= 100) {
    s = value.toStringAsFixed(1);
  } else {
    s = value.toStringAsFixed(2).replaceFirst(RegExp(r'\.?0+$'), '');
  }
  if (unit == null || unit.isEmpty) return s;
  if (unit == r'$' || unit == '¥' || unit == '€' || unit == '£') {
    return value < 0 ? '-$unit${s.substring(1)}' : '$unit$s';
  }
  if (unit == '%') return '$s%';
  return '$s $unit';
}

double? _asDouble(Object? raw) {
  if (raw is num) return raw.toDouble();
  if (raw is String) return double.tryParse(raw.trim());
  return null;
}

Color _deltaColor(BotSeatThemeData theme, String? tone, Object? delta) {
  final p = theme.palette;
  final norm = (tone ?? 'auto').trim().toLowerCase();
  if (norm == 'positive' || norm == 'success' || norm == 'good' || norm == 'up' || norm == 'green') {
    return p.ok;
  }
  if (norm == 'negative' || norm == 'danger' || norm == 'error' || norm == 'down' || norm == 'red') {
    return p.danger;
  }
  if (norm == 'neutral' || norm == 'muted' || norm == 'flat') {
    return p.muted;
  }
  if (delta is num) {
    if (delta > 0) return p.ok;
    if (delta < 0) return p.danger;
    return p.muted;
  }
  if (delta is String) {
    final t = delta.trim();
    if (t.startsWith('+') || t.startsWith('↑')) return p.ok;
    if (t.startsWith('-') || t.startsWith('↓')) return p.danger;
  }
  return p.muted;
}

// =============================================================================
// Spec 016 Chart Block (bar / hbar / line / area / pie / donut / scatter /
// radar / funnel / gauge / stat)
// =============================================================================

/// Renders a Spec 016 ```chart JSON block natively with `CustomPainter`.
class RichChartBlock extends StatelessWidget {
  const RichChartBlock({
    super.key,
    this.source,
    this.spec,
    this.streaming = false,
  });

  final String? source;
  final Map<String, dynamic>? spec;
  final bool streaming;

  @override
  Widget build(BuildContext context) {
    if (streaming) {
      return _RichSkeletonCard(
        key: const ValueKey<String>('rich-chart-skeleton'),
        label: context.tr('正在生成图表…', 'Generating chart…'),
      );
    }

    final Map<String, dynamic>? parsed = spec ??
        () {
          final decoded = decodeRelaxedJson(source ?? '');
          return decoded is Map ? Map<String, dynamic>.from(decoded) : null;
        }();

    if (parsed == null) {
      return CodeBlockCard(code: source ?? '', language: 'chart');
    }

    final type = (parsed['type'] ?? '').toString().trim().toLowerCase();
    final title = parsed['title']?.toString();
    final subtitle = parsed['subtitle']?.toString();
    final unit = parsed['unit']?.toString();

    if (type == 'stat') {
      final rawItems = (parsed['items'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
      if (rawItems.isEmpty) {
        return CodeBlockCard(code: source ?? jsonEncode(parsed), language: 'chart');
      }
      return _RichCardFrame(
        key: const ValueKey<String>('rich-chart-block'),
        title: title,
        subtitle: subtitle,
        unit: unit,
        child: RichStatTiles(items: rawItems.map((m) => Map<String, dynamic>.from(m)).toList()),
      );
    }

    final Widget? chartBody = switch (type) {
      'hbar' => _buildHBar(context, parsed, unit),
      'bar' => _buildBar(context, parsed, unit),
      'line' || 'area' => _buildLineOrArea(context, parsed, unit, area: type == 'area'),
      'pie' || 'donut' => _buildPieOrDonut(context, parsed, unit, donut: type == 'donut'),
      'gauge' => _buildGauge(context, parsed, unit),
      'funnel' => _buildFunnel(context, parsed, unit),
      'scatter' => _buildScatter(context, parsed),
      'radar' => _buildRadar(context, parsed),
      _ => null,
    };

    if (chartBody == null) {
      return CodeBlockCard(code: source ?? jsonEncode(parsed), language: 'chart');
    }

    return _RichCardFrame(
      key: const ValueKey<String>('rich-chart-block'),
      title: title,
      subtitle: subtitle,
      unit: unit,
      child: chartBody,
    );
  }

  List<_ChartPoint> _extractPoints(Map<String, dynamic> spec) {
    final data = (spec['data'] as List? ?? const <dynamic>[]).whereType<Map>();
    final out = <_ChartPoint>[];
    for (final d in data) {
      final label = (d['label'] ?? d['name'] ?? '').toString();
      final val = _asDouble(d['value']);
      if (val != null) {
        out.add(_ChartPoint(label, val, highlight: d['highlight'] == true, note: d['note']?.toString()));
      }
    }
    if (out.isNotEmpty) return out;

    final cats = (spec['categories'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
    final series = (spec['series'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    if (cats.isNotEmpty && series.isNotEmpty) {
      final vals = (series.first['values'] as List? ?? const <dynamic>[]).map(_asDouble).toList();
      final hl = (series.first['highlightIndexes'] as List? ?? const <dynamic>[])
          .whereType<num>()
          .map((e) => e.toInt())
          .toSet();
      for (var i = 0; i < math.min(cats.length, vals.length); i++) {
        if (vals[i] != null) {
          out.add(_ChartPoint(cats[i], vals[i]!, highlight: hl.contains(i)));
        }
      }
    }
    return out;
  }

  Widget? _buildHBar(BuildContext context, Map<String, dynamic> spec, String? unit) {
    final pts = _extractPoints(spec);
    if (pts.isEmpty) return null;
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final palette = _chartPalette(theme);
    final maxVal = pts.map((e) => e.value.abs()).fold<double>(0, math.max);
    final hasAnyHighlight = pts.any((e) => e.highlight);

    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        for (var i = 0; i < pts.length; i++)
          Padding(
            padding: EdgeInsets.only(bottom: i == pts.length - 1 ? 0 : 9),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: <Widget>[
                Row(
                  children: <Widget>[
                    Expanded(
                      child: Text(
                        pts[i].label,
                        style: theme.typography.secondary.copyWith(
                          color: pts[i].highlight ? p.text : p.text2,
                          fontWeight: pts[i].highlight ? uiWeight(FontWeight.w600) : FontWeight.w500,
                        ),
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ),
                    const SizedBox(width: 8),
                    Text(
                      _formatNumber(pts[i].value, unit: unit),
                      style: theme.typography.mono.copyWith(
                        fontSize: 12,
                        fontWeight: pts[i].highlight ? uiWeight(FontWeight.w700) : FontWeight.w500,
                        color: pts[i].highlight ? palette.first : p.text2,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 4),
                LayoutBuilder(
                  builder: (context, c) {
                    final ratio = maxVal <= 0 ? 0.0 : (pts[i].value.abs() / maxVal).clamp(0.03, 1.0);
                    final fill = hasAnyHighlight
                        ? (pts[i].highlight ? palette.first : p.muted.withValues(alpha: 0.35))
                        : palette[i % palette.length];
                    return ClipRRect(
                      borderRadius: BorderRadius.circular(5),
                      child: Container(
                        height: 9,
                        color: p.surface,
                        alignment: Alignment.centerLeft,
                        child: Container(
                          width: c.maxWidth * ratio,
                          height: 9,
                          decoration: BoxDecoration(color: fill, borderRadius: BorderRadius.circular(5)),
                        ),
                      ),
                    );
                  },
                ),
                if (pts[i].note != null && pts[i].note!.isNotEmpty)
                  Padding(
                    padding: const EdgeInsets.only(top: 2),
                    child: Text(pts[i].note!, style: theme.typography.caption.copyWith(color: p.muted, fontSize: 11)),
                  ),
              ],
            ),
          ),
      ],
    );
  }

  Widget? _buildBar(BuildContext context, Map<String, dynamic> spec, String? unit) {
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final cats = (spec['categories'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
    final rawSeries = (spec['series'] as List? ?? const <dynamic>[]).whereType<Map>().toList();

    List<String> labels;
    List<_ChartSeries> seriesList;

    if (cats.isNotEmpty && rawSeries.isNotEmpty) {
      labels = cats;
      seriesList = <_ChartSeries>[
        for (var i = 0; i < rawSeries.length; i++)
          _ChartSeries(
            name: (rawSeries[i]['name'] ?? 'S${i + 1}').toString(),
            values: (rawSeries[i]['values'] as List? ?? const <dynamic>[]).map((e) => _asDouble(e) ?? 0).toList(),
            color: palette[i % palette.length],
            highlightIndexes: (rawSeries[i]['highlightIndexes'] as List? ?? const <dynamic>[])
                .whereType<num>()
                .map((e) => e.toInt())
                .toSet(),
          ),
      ];
    } else {
      final pts = _extractPoints(spec);
      if (pts.isEmpty) return null;
      labels = pts.map((e) => e.label).toList();
      final hl = <int>{
        for (var i = 0; i < pts.length; i++)
          if (pts[i].highlight) i
      };
      seriesList = <_ChartSeries>[
        _ChartSeries(
          name: spec['title']?.toString() ?? '',
          values: pts.map((e) => e.value).toList(),
          color: palette.first,
          highlightIndexes: hl,
        ),
      ];
    }

    final stacked = spec['stack'] == true;
    final height = (_asDouble(spec['height']) ?? 188).clamp(140.0, 280.0);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (seriesList.length > 1) _LegendRow(series: seriesList),
        SizedBox(
          height: height,
          child: CustomPaint(
            painter: _VerticalBarPainter(
              labels: labels,
              series: seriesList,
              stacked: stacked,
              unit: unit,
              palette: theme.palette,
              accent: palette.first,
            ),
          ),
        ),
      ],
    );
  }

  Widget? _buildLineOrArea(BuildContext context, Map<String, dynamic> spec, String? unit, {required bool area}) {
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final cats = (spec['categories'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
    final rawSeries = (spec['series'] as List? ?? const <dynamic>[]).whereType<Map>().toList();

    List<String> labels;
    List<_ChartSeries> seriesList;

    if (cats.isNotEmpty && rawSeries.isNotEmpty) {
      labels = cats;
      seriesList = <_ChartSeries>[
        for (var i = 0; i < rawSeries.length; i++)
          _ChartSeries(
            name: (rawSeries[i]['name'] ?? 'S${i + 1}').toString(),
            values: (rawSeries[i]['values'] as List? ?? const <dynamic>[]).map((e) => _asDouble(e) ?? 0).toList(),
            color: palette[i % palette.length],
          ),
      ];
    } else {
      final pts = _extractPoints(spec);
      if (pts.isEmpty) return null;
      labels = pts.map((e) => e.label).toList();
      seriesList = <_ChartSeries>[
        _ChartSeries(
          name: spec['title']?.toString() ?? '',
          values: pts.map((e) => e.value).toList(),
          color: palette.first,
        ),
      ];
    }

    final height = (_asDouble(spec['height']) ?? 188).clamp(140.0, 280.0);
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (seriesList.length > 1) _LegendRow(series: seriesList),
        SizedBox(
          height: height,
          child: CustomPaint(
            painter: _LineAreaPainter(
              labels: labels,
              series: seriesList,
              area: area,
              unit: unit,
              palette: theme.palette,
            ),
          ),
        ),
      ],
    );
  }

  Widget? _buildPieOrDonut(BuildContext context, Map<String, dynamic> spec, String? unit, {required bool donut}) {
    final pts = _extractPoints(spec);
    if (pts.isEmpty) return null;
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final palette = _chartPalette(theme);
    final total = pts.fold<double>(0, (acc, e) => acc + math.max(0, e.value));
    if (total <= 0) return null;

    return Row(
      crossAxisAlignment: CrossAxisAlignment.center,
      children: <Widget>[
        SizedBox(
          width: 126,
          height: 126,
          child: CustomPaint(
            painter: _PiePainter(
              values: pts.map((e) => math.max(0.0, e.value)).toList(),
              colors: <Color>[for (var i = 0; i < pts.length; i++) palette[i % palette.length]],
              donut: donut,
              centerText: donut ? _formatNumber(total, unit: unit) : null,
              textColor: p.text,
              surface: p.card,
            ),
          ),
        ),
        const SizedBox(width: 14),
        Expanded(
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: <Widget>[
              for (var i = 0; i < pts.length; i++)
                Padding(
                  padding: const EdgeInsets.only(bottom: 6),
                  child: Row(
                    children: <Widget>[
                      Container(
                        width: 9,
                        height: 9,
                        decoration: BoxDecoration(color: palette[i % palette.length], shape: BoxShape.circle),
                      ),
                      const SizedBox(width: 7),
                      Expanded(
                        child: Text(
                          pts[i].label,
                          style: theme.typography.secondary.copyWith(color: p.text2),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                      ),
                      const SizedBox(width: 6),
                      Text(
                        '${((math.max(0, pts[i].value) / total) * 100).toStringAsFixed(0)}%',
                        style: theme.typography.mono.copyWith(fontSize: 11.5, color: p.muted),
                      ),
                    ],
                  ),
                ),
            ],
          ),
        ),
      ],
    );
  }

  Widget? _buildGauge(BuildContext context, Map<String, dynamic> spec, String? unit) {
    final val = _asDouble(spec['value']);
    if (val == null) return null;
    final minVal = _asDouble(spec['min']) ?? 0;
    final maxVal = _asDouble(spec['max']) ?? 100;
    final label = spec['label']?.toString();
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final fraction = maxVal <= minVal ? 0.0 : ((val - minVal) / (maxVal - minVal)).clamp(0.0, 1.0);

    return Center(
      child: SizedBox(
        width: 180,
        height: 136,
        child: CustomPaint(
          painter: _GaugePainter(
            fraction: fraction,
            valueText: _formatNumber(val, unit: unit),
            label: label,
            accent: palette.first,
            palette: theme.palette,
          ),
        ),
      ),
    );
  }

  Widget? _buildFunnel(BuildContext context, Map<String, dynamic> spec, String? unit) {
    final pts = _extractPoints(spec);
    if (pts.isEmpty) return null;
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final maxVal = pts.map((e) => e.value.abs()).fold<double>(0, math.max);

    return Column(
      children: <Widget>[
        for (var i = 0; i < pts.length; i++)
          Padding(
            padding: const EdgeInsets.only(bottom: 6),
            child: LayoutBuilder(
              builder: (context, c) {
                final ratio = maxVal <= 0 ? 0.3 : (pts[i].value.abs() / maxVal).clamp(0.28, 1.0);
                return Center(
                  child: Container(
                    width: c.maxWidth * ratio,
                    padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 7),
                    decoration: BoxDecoration(
                      color: palette[i % palette.length].withValues(alpha: theme.isDark ? 0.28 : 0.16),
                      borderRadius: BorderRadius.circular(8),
                      border: Border.all(color: palette[i % palette.length].withValues(alpha: 0.45), width: 0.8),
                    ),
                    child: Row(
                      mainAxisAlignment: MainAxisAlignment.spaceBetween,
                      children: <Widget>[
                        Flexible(
                          child: Text(
                            pts[i].label,
                            style: theme.typography.secondary
                                .copyWith(color: theme.palette.text, fontWeight: FontWeight.w500),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        const SizedBox(width: 6),
                        Text(
                          _formatNumber(pts[i].value, unit: unit),
                          style: theme.typography.mono
                              .copyWith(fontSize: 12, fontWeight: uiWeight(FontWeight.w600), color: theme.palette.text),
                        ),
                      ],
                    ),
                  ),
                );
              },
            ),
          ),
      ],
    );
  }

  Widget? _buildScatter(BuildContext context, Map<String, dynamic> spec) {
    final rawPts = (spec['points'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    if (rawPts.isEmpty) return null;
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final points = <_ScatterPt>[];
    final groups = <String>[];
    for (final m in rawPts) {
      final x = _asDouble(m['x']);
      final y = _asDouble(m['y']);
      if (x == null || y == null) continue;
      final group = (m['group'] ?? '').toString();
      if (group.isNotEmpty && !groups.contains(group)) groups.add(group);
      final idx = group.isEmpty ? 0 : groups.indexOf(group);
      points.add(_ScatterPt(x, y, palette[idx % palette.length], highlight: m['highlight'] == true));
    }
    if (points.isEmpty) return null;
    return SizedBox(
      height: 184,
      child: CustomPaint(
        painter: _ScatterPainter(
          points: points,
          xLabel: spec['xLabel']?.toString(),
          yLabel: spec['yLabel']?.toString(),
          palette: theme.palette,
        ),
      ),
    );
  }

  Widget? _buildRadar(BuildContext context, Map<String, dynamic> spec) {
    final rawInd = (spec['indicators'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    final rawSer = (spec['series'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    if (rawInd.length < 3 || rawSer.isEmpty) return null;
    final theme = BotSeatTheme.of(context);
    final palette = _chartPalette(theme);
    final names = rawInd.map((e) => (e['name'] ?? '').toString()).toList();
    final maxes = rawInd.map((e) => (_asDouble(e['max']) ?? 100).clamp(1e-6, double.infinity)).toList();
    final series = <_ChartSeries>[
      for (var i = 0; i < rawSer.length; i++)
        _ChartSeries(
          name: (rawSer[i]['name'] ?? 'S${i + 1}').toString(),
          values: (rawSer[i]['values'] as List? ?? const <dynamic>[]).map((e) => _asDouble(e) ?? 0).toList(),
          color: palette[i % palette.length],
        ),
    ];
    return Column(
      children: <Widget>[
        if (series.length > 1) _LegendRow(series: series),
        SizedBox(
          height: 204,
          child: CustomPaint(
            painter: _RadarPainter(names: names, maxes: maxes, series: series, palette: theme.palette),
          ),
        ),
      ],
    );
  }
}

// =============================================================================
// Spec 016 Stat Tiles
// =============================================================================

class RichStatTiles extends StatelessWidget {
  const RichStatTiles({super.key, required this.items});

  final List<Map<String, dynamic>> items;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return LayoutBuilder(
      builder: (context, constraints) {
        final cols = constraints.maxWidth >= 320 && items.length >= 3 ? 3 : (items.length == 1 ? 1 : 2);
        final gap = 8.0;
        final tileWidth = (constraints.maxWidth - gap * (cols - 1)) / cols;
        return Wrap(
          spacing: gap,
          runSpacing: gap,
          children: <Widget>[
            for (final item in items)
              Container(
                width: tileWidth,
                padding: const EdgeInsets.fromLTRB(11, 10, 11, 10),
                decoration: BoxDecoration(
                  color: p.surface.withValues(alpha: theme.isDark ? 0.85 : 0.72),
                  borderRadius: BorderRadius.circular(12),
                  border: Border.all(color: p.hairline, width: 0.7),
                ),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: <Widget>[
                    Text(
                      (item['label'] ?? '').toString(),
                      style: theme.typography.caption.copyWith(color: p.muted, fontSize: 11),
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                    ),
                    const SizedBox(height: 4),
                    Row(
                      crossAxisAlignment: CrossAxisAlignment.baseline,
                      textBaseline: TextBaseline.alphabetic,
                      children: <Widget>[
                        Flexible(
                          child: Text(
                            item['value']?.toString() ?? '—',
                            style: theme.typography.body
                                .copyWith(fontSize: 18, fontWeight: uiWeight(FontWeight.w700), letterSpacing: -0.4),
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                        ),
                        if (item['unit'] != null && item['unit'].toString().isNotEmpty) ...<Widget>[
                          const SizedBox(width: 3),
                          Text(
                            item['unit'].toString(),
                            style: theme.typography.caption.copyWith(color: p.muted, fontSize: 11),
                          ),
                        ],
                      ],
                    ),
                    if (item['delta'] != null && item['delta'].toString().isNotEmpty) ...<Widget>[
                      const SizedBox(height: 3),
                      Text(
                        item['delta'] is num && (item['delta'] as num) > 0
                            ? '+${item['delta']}'
                            : item['delta'].toString(),
                        style: theme.typography.caption.copyWith(
                          fontSize: 11,
                          fontWeight: uiWeight(FontWeight.w600),
                          color: _deltaColor(theme, item['deltaTone']?.toString(), item['delta']),
                        ),
                      ),
                    ],
                    if (item['note'] != null && item['note'].toString().isNotEmpty) ...<Widget>[
                      const SizedBox(height: 2),
                      Text(
                        item['note'].toString(),
                        style: theme.typography.caption.copyWith(color: p.muted, fontSize: 10.5),
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                      ),
                    ],
                  ],
                ),
              ),
          ],
        );
      },
    );
  }
}

// =============================================================================
// Spec 016 DataTable Block (```datatable)
// =============================================================================

class RichDataTableBlock extends StatelessWidget {
  const RichDataTableBlock({
    super.key,
    this.source,
    this.spec,
    this.streaming = false,
  });

  final String? source;
  final Map<String, dynamic>? spec;
  final bool streaming;

  @override
  Widget build(BuildContext context) {
    if (streaming) {
      return _RichSkeletonCard(
        key: const ValueKey<String>('rich-datatable-skeleton'),
        label: context.tr('正在生成数据表…', 'Generating data table…'),
      );
    }

    final Map<String, dynamic>? parsed = spec ??
        () {
          final decoded = decodeRelaxedJson(source ?? '');
          return decoded is Map ? Map<String, dynamic>.from(decoded) : null;
        }();
    if (parsed == null) {
      return CodeBlockCard(code: source ?? '', language: 'datatable');
    }

    final columns = (parsed['columns'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    final rows = (parsed['rows'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    if (columns.isEmpty) {
      return CodeBlockCard(code: source ?? jsonEncode(parsed), language: 'datatable');
    }

    final title = parsed['title']?.toString();
    final footnote = parsed['footnote']?.toString();
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;

    return _RichCardFrame(
      key: const ValueKey<String>('rich-datatable-block'),
      title: title,
      padding: EdgeInsets.zero,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          SingleChildScrollView(
            scrollDirection: Axis.horizontal,
            child: Table(
              defaultColumnWidth: const IntrinsicColumnWidth(),
              border: TableBorder(horizontalInside: BorderSide(color: p.separator, width: 0.5)),
              children: <TableRow>[
                TableRow(
                  decoration: BoxDecoration(color: p.surface),
                  children: <Widget>[
                    for (final col in columns)
                      Padding(
                        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                        child: Text(
                          (col['label'] ?? col['key'] ?? '').toString(),
                          textAlign: _colAlign(col),
                          style:
                              theme.typography.caption.copyWith(fontWeight: uiWeight(FontWeight.w600), color: p.text2),
                        ),
                      ),
                  ],
                ),
                for (final row in rows)
                  TableRow(
                    children: <Widget>[
                      for (final col in columns)
                        Padding(
                          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
                          child: _buildCell(context, col, row[col['key']]),
                        ),
                    ],
                  ),
              ],
            ),
          ),
          if (footnote != null && footnote.isNotEmpty)
            Padding(
              padding: const EdgeInsets.fromLTRB(12, 6, 12, 9),
              child: Text(footnote, style: theme.typography.caption.copyWith(color: p.muted, fontSize: 11)),
            ),
        ],
      ),
    );
  }

  TextAlign _colAlign(Map col) {
    final explicit = col['align']?.toString().toLowerCase();
    if (explicit == 'right') return TextAlign.right;
    if (explicit == 'center') return TextAlign.center;
    final type = col['type']?.toString().toLowerCase();
    if (type == 'number' || type == 'currency' || type == 'percent' || type == 'delta') {
      return TextAlign.right;
    }
    return TextAlign.left;
  }

  Widget _buildCell(BuildContext context, Map col, Object? value) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final align = _colAlign(col);
    final type = (col['type'] ?? 'text').toString().toLowerCase();
    final style = theme.typography.secondary.copyWith(color: p.text, fontSize: 13);

    if (value == null) {
      return Text('—', textAlign: align, style: style.copyWith(color: p.faint));
    }

    if (type == 'progress') {
      final numVal = (_asDouble(value) ?? 0).clamp(0.0, 100.0);
      final ratio = numVal > 1 ? numVal / 100.0 : numVal;
      final fillColor = theme.accent.accent == AccentColor.black ? p.primary : theme.accent.color;
      return SizedBox(
        width: 96,
        child: Row(
          children: <Widget>[
            Expanded(
              child: ClipRRect(
                borderRadius: BorderRadius.circular(4),
                child: Container(
                  height: 7,
                  color: p.surface,
                  alignment: Alignment.centerLeft,
                  child: FractionallySizedBox(
                    widthFactor: ratio.clamp(0.0, 1.0),
                    child: Container(color: fillColor),
                  ),
                ),
              ),
            ),
            const SizedBox(width: 6),
            Text('${(ratio * 100).round()}%', style: theme.typography.mono.copyWith(fontSize: 11, color: p.text2)),
          ],
        ),
      );
    }

    if (type == 'badge') {
      final label = value is Map ? (value['label'] ?? value['text'] ?? '').toString() : value.toString();
      final toneRaw = value is Map ? value['tone']?.toString() : null;
      final tone = switch ((toneRaw ?? '').toLowerCase()) {
        'success' || 'ok' || 'positive' || 'green' => StatusTone.todo,
        'warning' || 'warn' || 'amber' => StatusTone.pendingDecision,
        'danger' || 'error' || 'red' => StatusTone.overdue,
        'info' || 'blue' || 'accent' => StatusTone.pendingApproval,
        _ => StatusTone.neutral,
      };
      return Align(
        alignment: align == TextAlign.right ? Alignment.centerRight : Alignment.centerLeft,
        child: StatusPill(label: label, tone: tone),
      );
    }

    if (type == 'delta') {
      final numVal = _asDouble(value);
      final text =
          numVal != null && numVal > 0 ? '+${_formatNumber(numVal, unit: col['unit']?.toString())}' : value.toString();
      final color = _deltaColor(theme, null, numVal ?? value);
      return Text(text,
          textAlign: align,
          style: theme.typography.mono.copyWith(fontSize: 12.5, fontWeight: uiWeight(FontWeight.w600), color: color));
    }

    if (type == 'currency') {
      final numVal = _asDouble(value);
      final sym = (col['currency'] ?? col['unit'] ?? r'$').toString();
      final formatted = numVal != null ? _formatNumber(numVal, unit: sym) : value.toString();
      return Text(formatted, textAlign: align, style: theme.typography.mono.copyWith(fontSize: 12.5, color: p.text));
    }

    if (type == 'percent') {
      final numVal = _asDouble(value);
      final formatted = numVal != null
          ? _formatNumber(numVal <= 1 && numVal >= -1 ? numVal * 100 : numVal, unit: '%')
          : value.toString();
      return Text(formatted, textAlign: align, style: theme.typography.mono.copyWith(fontSize: 12.5, color: p.text));
    }

    if (type == 'number') {
      final numVal = _asDouble(value);
      final formatted = numVal != null ? _formatNumber(numVal, unit: col['unit']?.toString()) : value.toString();
      return Text(formatted, textAlign: align, style: theme.typography.mono.copyWith(fontSize: 12.5, color: p.text));
    }

    return Text(value.toString(), textAlign: align, style: style);
  }
}

// =============================================================================
// Spec 016 Structured Presentation Payload (`metadata.presentation`)
// =============================================================================

class RichPresentationView extends StatelessWidget {
  const RichPresentationView({super.key, required this.presentation});

  final Map<String, dynamic> presentation;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final title = presentation['title']?.toString();
    final blocks = (presentation['blocks'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
    final places = <String, Map<String, dynamic>>{};
    for (final raw in (presentation['places'] as List? ?? const <dynamic>[]).whereType<Map>()) {
      final id = raw['id']?.toString();
      if (id != null && id.isNotEmpty) places[id] = Map<String, dynamic>.from(raw);
    }

    return Column(
      key: const ValueKey<String>('rich-presentation-view'),
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: <Widget>[
        if (title != null && title.isNotEmpty) ...<Widget>[
          Text(title,
              style: theme.typography.body
                  .copyWith(fontSize: 17, fontWeight: uiWeight(FontWeight.w700), letterSpacing: -0.3)),
          const SizedBox(height: 10),
        ],
        for (var i = 0; i < blocks.length; i++) ...<Widget>[
          if (i > 0) const SizedBox(height: 10),
          _buildBlock(context, Map<String, dynamic>.from(blocks[i]), places, p, theme),
        ],
      ],
    );
  }

  Widget _buildBlock(
    BuildContext context,
    Map<String, dynamic> block,
    Map<String, Map<String, dynamic>> places,
    BotSeatPalette p,
    BotSeatThemeData theme,
  ) {
    final type = (block['type'] ?? '').toString();
    switch (type) {
      case 'markdown':
        return MarkdownView(data: (block['content'] ?? '').toString(), enableRichBlocks: true);
      case 'chart':
        final spec = block['spec'];
        if (spec is Map) {
          return RichChartBlock(spec: Map<String, dynamic>.from(spec));
        }
        return RichChartBlock(source: spec?.toString() ?? '');
      case 'data_table':
        final spec = block['spec'];
        if (spec is Map) {
          return RichDataTableBlock(spec: Map<String, dynamic>.from(spec));
        }
        return RichDataTableBlock(source: spec?.toString() ?? '');
      case 'stat_tiles':
        final items = (block['items'] as List? ?? const <dynamic>[])
            .whereType<Map>()
            .map((m) => Map<String, dynamic>.from(m))
            .toList();
        return RichStatTiles(items: items);
      case 'place_map':
        final ids = (block['placeIds'] as List? ?? const <dynamic>[]).map((e) => e.toString()).toList();
        final resolved = <Map<String, dynamic>>[
          for (final id in ids)
            if (places.containsKey(id)) places[id]!
        ];
        return _RichCardFrame(
          title: block['title']?.toString() ?? context.tr('地点清单', 'Places'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (var i = 0; i < resolved.length; i++)
                Padding(
                  padding: EdgeInsets.only(bottom: i == resolved.length - 1 ? 0 : 8),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Icon(BotSeatIcons.map, size: 15, color: theme.accent.color),
                      const SizedBox(width: 6),
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Text('${i + 1}. ${resolved[i]['name'] ?? ''}',
                                style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                            if ((resolved[i]['notes'] ?? resolved[i]['address'] ?? '').toString().isNotEmpty)
                              Text(
                                (resolved[i]['notes'] ?? resolved[i]['address']).toString(),
                                style: theme.typography.caption.copyWith(color: p.muted),
                              ),
                          ],
                        ),
                      ),
                    ],
                  ),
                ),
            ],
          ),
        );
      case 'ranked_media_list':
        final items = (block['items'] as List? ?? const <dynamic>[]).whereType<Map>().toList();
        return _RichCardFrame(
          title: block['title']?.toString() ?? context.tr('推荐列表', 'Ranked list'),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: <Widget>[
              for (var i = 0; i < items.length; i++)
                Padding(
                  padding: EdgeInsets.only(bottom: i == items.length - 1 ? 0 : 8),
                  child: Row(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: <Widget>[
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: <Widget>[
                            Text('${i + 1}. ${items[i]['title'] ?? ''}',
                                style: theme.typography.rowTitle.copyWith(fontSize: 13.5)),
                            if ((items[i]['subtitle'] ?? '').toString().isNotEmpty)
                              Text(items[i]['subtitle'].toString(),
                                  style: theme.typography.caption.copyWith(color: p.text2)),
                            if ((items[i]['description'] ?? '').toString().isNotEmpty)
                              Text(items[i]['description'].toString(),
                                  style: theme.typography.caption.copyWith(color: p.muted)),
                          ],
                        ),
                      ),
                      if (items[i]['rating'] is num)
                        StatusPill(
                            label: '★ ${(items[i]['rating'] as num).toStringAsFixed(1)}',
                            tone: StatusTone.pendingApproval),
                    ],
                  ),
                ),
            ],
          ),
        );
      default:
        return const SizedBox.shrink();
    }
  }
}

// =============================================================================
// Shared Card Frame, Legend & CustomPainters
// =============================================================================

class _RichCardFrame extends StatelessWidget {
  const _RichCardFrame({
    super.key,
    this.title,
    this.subtitle,
    this.unit,
    this.padding = const EdgeInsets.all(13),
    required this.child,
  });

  final String? title;
  final String? subtitle;
  final String? unit;
  final EdgeInsets padding;
  final Widget child;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    final hasHeader = (title != null && title!.isNotEmpty) || (unit != null && unit!.isNotEmpty);
    return Container(
      decoration: BoxDecoration(
        color: p.card,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: p.hairline, width: 0.8),
        boxShadow: <BoxShadow>[
          BoxShadow(
              color: p.isDark ? const Color(0x28000000) : const Color(0x0A000000),
              blurRadius: 10,
              offset: const Offset(0, 2)),
        ],
      ),
      clipBehavior: Clip.antiAlias,
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.stretch,
        children: <Widget>[
          if (hasHeader)
            Padding(
              padding: const EdgeInsets.fromLTRB(13, 11, 13, 6),
              child: Row(
                crossAxisAlignment: CrossAxisAlignment.baseline,
                textBaseline: TextBaseline.alphabetic,
                children: <Widget>[
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: <Widget>[
                        if (title != null && title!.isNotEmpty)
                          Text(title!,
                              style: theme.typography.rowTitle
                                  .copyWith(fontSize: 13.5, fontWeight: uiWeight(FontWeight.w600))),
                        if (subtitle != null && subtitle!.isNotEmpty)
                          Padding(
                            padding: const EdgeInsets.only(top: 2),
                            child: Text(subtitle!, style: theme.typography.caption.copyWith(color: p.muted)),
                          ),
                      ],
                    ),
                  ),
                  if (unit != null && unit!.isNotEmpty)
                    Text(unit!, style: theme.typography.caption.copyWith(color: p.muted, fontSize: 11)),
                ],
              ),
            ),
          Padding(padding: padding, child: child),
        ],
      ),
    );
  }
}

class _RichSkeletonCard extends StatelessWidget {
  const _RichSkeletonCard({super.key, required this.label});
  final String label;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    final p = theme.palette;
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 16),
      decoration: BoxDecoration(
        color: p.surface,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: p.hairline, width: 0.8),
      ),
      child: Row(
        children: <Widget>[
          Icon(BotSeatIcons.sparkle, size: 15, color: p.muted),
          const SizedBox(width: 8),
          Text(label, style: theme.typography.secondary.copyWith(color: p.muted)),
        ],
      ),
    );
  }
}

class _ChartPoint {
  const _ChartPoint(this.label, this.value, {this.highlight = false, this.note});
  final String label;
  final double value;
  final bool highlight;
  final String? note;
}

class _ChartSeries {
  const _ChartSeries(
      {required this.name, required this.values, required this.color, this.highlightIndexes = const <int>{}});
  final String name;
  final List<double> values;
  final Color color;
  final Set<int> highlightIndexes;
}

class _LegendRow extends StatelessWidget {
  const _LegendRow({required this.series});
  final List<_ChartSeries> series;

  @override
  Widget build(BuildContext context) {
    final theme = BotSeatTheme.of(context);
    return Padding(
      padding: const EdgeInsets.only(bottom: 8),
      child: Wrap(
        spacing: 12,
        runSpacing: 4,
        children: <Widget>[
          for (final s in series)
            Row(
              mainAxisSize: MainAxisSize.min,
              children: <Widget>[
                Container(width: 8, height: 8, decoration: BoxDecoration(color: s.color, shape: BoxShape.circle)),
                const SizedBox(width: 5),
                Text(s.name, style: theme.typography.caption.copyWith(color: theme.palette.text2, fontSize: 11.5)),
              ],
            ),
        ],
      ),
    );
  }
}

void _paintText(Canvas canvas, String text, Offset center, TextStyle style,
    {double maxWidth = 80, TextAlign align = TextAlign.center}) {
  final tp = TextPainter(
    text: TextSpan(text: text, style: style),
    textDirection: TextDirection.ltr,
    textAlign: align,
    maxLines: 1,
    ellipsis: '…',
  )..layout(maxWidth: maxWidth);
  final dx = switch (align) {
    TextAlign.left => center.dx,
    TextAlign.right => center.dx - tp.width,
    _ => center.dx - tp.width / 2,
  };
  tp.paint(canvas, Offset(dx, center.dy - tp.height / 2));
}

class _VerticalBarPainter extends CustomPainter {
  _VerticalBarPainter({
    required this.labels,
    required this.series,
    required this.stacked,
    required this.unit,
    required this.palette,
    required this.accent,
  });

  final List<String> labels;
  final List<_ChartSeries> series;
  final bool stacked;
  final String? unit;
  final BotSeatPalette palette;
  final Color accent;

  @override
  void paint(Canvas canvas, Size size) {
    if (labels.isEmpty || series.isEmpty) return;
    const leftPad = 36.0;
    const rightPad = 8.0;
    const topPad = 16.0;
    const bottomPad = 24.0;
    final plot = Rect.fromLTRB(leftPad, topPad, size.width - rightPad, size.height - bottomPad);
    if (plot.width <= 0 || plot.height <= 0) return;

    double maxVal = 0;
    for (var i = 0; i < labels.length; i++) {
      if (stacked) {
        final sum = series.fold<double>(0, (acc, s) => acc + (i < s.values.length ? math.max(0, s.values[i]) : 0));
        maxVal = math.max(maxVal, sum);
      } else {
        for (final s in series) {
          if (i < s.values.length) maxVal = math.max(maxVal, s.values[i].abs());
        }
      }
    }
    if (maxVal <= 0) maxVal = 1;

    final gridPaint = Paint()
      ..color = palette.separator.withValues(alpha: 0.55)
      ..strokeWidth = 0.6;
    final labelStyle = TextStyle(color: palette.muted, fontSize: 10);
    for (var g = 0; g <= 3; g++) {
      final y = plot.bottom - (plot.height * g / 3);
      canvas.drawLine(Offset(plot.left, y), Offset(plot.right, y), gridPaint);
      _paintText(canvas, _formatNumber(maxVal * g / 3), Offset(plot.left - 5, y), labelStyle,
          maxWidth: 34, align: TextAlign.right);
    }

    final groupWidth = plot.width / labels.length;
    final hasSingleHighlight = series.length == 1 && series.first.highlightIndexes.isNotEmpty;

    for (var i = 0; i < labels.length; i++) {
      final groupLeft = plot.left + i * groupWidth;
      if (stacked) {
        final bw = math.min(28.0, groupWidth * 0.54);
        final x = groupLeft + (groupWidth - bw) / 2;
        var yCursor = plot.bottom;
        for (final s in series) {
          final v = i < s.values.length ? math.max(0.0, s.values[i]) : 0.0;
          final h = (v / maxVal) * plot.height;
          final rect = RRect.fromRectAndCorners(
            Rect.fromLTWH(x, yCursor - h, bw, h),
            topLeft: const Radius.circular(4),
            topRight: const Radius.circular(4),
          );
          canvas.drawRRect(rect, Paint()..color = s.color);
          yCursor -= h;
        }
      } else {
        final count = series.length;
        final totalBarsW = math.min(groupWidth * 0.72, count * 26.0);
        final gap = count > 1 ? 3.0 : 0.0;
        final bw = math.max(4.0, (totalBarsW - gap * (count - 1)) / count);
        final startX = groupLeft + (groupWidth - totalBarsW) / 2;
        for (var sIdx = 0; sIdx < count; sIdx++) {
          final s = series[sIdx];
          final v = i < s.values.length ? math.max(0.0, s.values[i]) : 0.0;
          final h = (v / maxVal) * plot.height;
          final x = startX + sIdx * (bw + gap);
          final color = hasSingleHighlight
              ? (s.highlightIndexes.contains(i) ? accent : palette.muted.withValues(alpha: 0.35))
              : s.color;
          final rrect = RRect.fromRectAndCorners(
            Rect.fromLTWH(x, plot.bottom - h, bw, h),
            topLeft: const Radius.circular(4),
            topRight: const Radius.circular(4),
          );
          canvas.drawRRect(rrect, Paint()..color = color);
          if (count == 1 && labels.length <= 7) {
            _paintText(
              canvas,
              _formatNumber(v, unit: unit == '%' ? '%' : null),
              Offset(x + bw / 2, plot.bottom - h - 8),
              TextStyle(color: palette.text2, fontSize: 9.5, fontWeight: uiWeight(FontWeight.w600)),
              maxWidth: groupWidth,
            );
          }
        }
      }
      _paintText(
        canvas,
        labels[i],
        Offset(groupLeft + groupWidth / 2, size.height - 10),
        labelStyle,
        maxWidth: math.max(24, groupWidth - 2),
      );
    }
  }

  @override
  bool shouldRepaint(covariant _VerticalBarPainter old) => true;
}

class _LineAreaPainter extends CustomPainter {
  _LineAreaPainter({
    required this.labels,
    required this.series,
    required this.area,
    required this.unit,
    required this.palette,
  });

  final List<String> labels;
  final List<_ChartSeries> series;
  final bool area;
  final String? unit;
  final BotSeatPalette palette;

  @override
  void paint(Canvas canvas, Size size) {
    if (labels.isEmpty || series.isEmpty) return;
    const leftPad = 38.0;
    const rightPad = 10.0;
    const topPad = 14.0;
    const bottomPad = 24.0;
    final plot = Rect.fromLTRB(leftPad, topPad, size.width - rightPad, size.height - bottomPad);
    if (plot.width <= 0 || plot.height <= 0) return;

    double minVal = double.infinity;
    double maxVal = double.negativeInfinity;
    for (final s in series) {
      for (final v in s.values) {
        minVal = math.min(minVal, v);
        maxVal = math.max(maxVal, v);
      }
    }
    if (!minVal.isFinite || !maxVal.isFinite) return;
    if (minVal > 0) minVal = 0;
    if (maxVal == minVal) maxVal = minVal + 1;

    final gridPaint = Paint()
      ..color = palette.separator.withValues(alpha: 0.55)
      ..strokeWidth = 0.6;
    final labelStyle = TextStyle(color: palette.muted, fontSize: 10);
    for (var g = 0; g <= 3; g++) {
      final y = plot.bottom - (plot.height * g / 3);
      final v = minVal + (maxVal - minVal) * g / 3;
      canvas.drawLine(Offset(plot.left, y), Offset(plot.right, y), gridPaint);
      _paintText(canvas, _formatNumber(v), Offset(plot.left - 5, y), labelStyle, maxWidth: 36, align: TextAlign.right);
    }

    final stepX = labels.length <= 1 ? 0.0 : plot.width / (labels.length - 1);

    for (final s in series) {
      if (s.values.isEmpty) continue;
      final path = Path();
      final areaPath = Path();
      final pts = <Offset>[];
      final n = math.min(labels.length, s.values.length);
      for (var i = 0; i < n; i++) {
        final x = labels.length == 1 ? plot.center.dx : plot.left + i * stepX;
        final t = (s.values[i] - minVal) / (maxVal - minVal);
        final y = plot.bottom - t * plot.height;
        pts.add(Offset(x, y));
        if (i == 0) {
          path.moveTo(x, y);
          areaPath.moveTo(x, plot.bottom);
          areaPath.lineTo(x, y);
        } else {
          path.lineTo(x, y);
          areaPath.lineTo(x, y);
        }
      }
      if (area && pts.isNotEmpty) {
        areaPath.lineTo(pts.last.dx, plot.bottom);
        areaPath.close();
        canvas.drawPath(
          areaPath,
          Paint()
            ..shader = LinearGradient(
              begin: Alignment.topCenter,
              end: Alignment.bottomCenter,
              colors: <Color>[s.color.withValues(alpha: 0.28), s.color.withValues(alpha: 0.02)],
            ).createShader(plot),
        );
      }
      canvas.drawPath(
        path,
        Paint()
          ..color = s.color
          ..style = PaintingStyle.stroke
          ..strokeWidth = 2.2
          ..strokeCap = StrokeCap.round
          ..strokeJoin = StrokeJoin.round,
      );
      if (pts.length <= 12) {
        for (final pt in pts) {
          canvas.drawCircle(pt, 3.2, Paint()..color = palette.card);
          canvas.drawCircle(pt, 2.2, Paint()..color = s.color);
        }
      }
    }

    final labelStep = math.max(1, (labels.length / 5).ceil());
    for (var i = 0; i < labels.length; i += labelStep) {
      final x = labels.length == 1 ? plot.center.dx : plot.left + i * stepX;
      _paintText(canvas, labels[i], Offset(x, size.height - 10), labelStyle, maxWidth: 54);
    }
  }

  @override
  bool shouldRepaint(covariant _LineAreaPainter old) => true;
}

class _PiePainter extends CustomPainter {
  _PiePainter({
    required this.values,
    required this.colors,
    required this.donut,
    required this.centerText,
    required this.textColor,
    required this.surface,
  });

  final List<double> values;
  final List<Color> colors;
  final bool donut;
  final String? centerText;
  final Color textColor;
  final Color surface;

  @override
  void paint(Canvas canvas, Size size) {
    final total = values.fold<double>(0, (a, b) => a + b);
    if (total <= 0) return;
    final rect = Rect.fromCircle(center: size.center(Offset.zero), radius: math.min(size.width, size.height) / 2 - 4);
    var start = -math.pi / 2;
    for (var i = 0; i < values.length; i++) {
      final sweep = (values[i] / total) * math.pi * 2;
      canvas.drawArc(rect, start, sweep, true, Paint()..color = colors[i]);
      start += sweep;
    }
    if (donut) {
      canvas.drawCircle(size.center(Offset.zero), rect.width * 0.29, Paint()..color = surface);
      if (centerText != null) {
        _paintText(
          canvas,
          centerText!,
          size.center(Offset.zero),
          TextStyle(color: textColor, fontSize: 12.5, fontWeight: uiWeight(FontWeight.w700)),
          maxWidth: rect.width * 0.54,
        );
      }
    }
  }

  @override
  bool shouldRepaint(covariant _PiePainter old) => true;
}

class _GaugePainter extends CustomPainter {
  _GaugePainter({
    required this.fraction,
    required this.valueText,
    required this.label,
    required this.accent,
    required this.palette,
  });

  final double fraction;
  final String valueText;
  final String? label;
  final Color accent;
  final BotSeatPalette palette;

  @override
  void paint(Canvas canvas, Size size) {
    final center = Offset(size.width / 2, size.height * 0.62);
    final radius = math.min(size.width / 2 - 14, size.height * 0.52);
    final rect = Rect.fromCircle(center: center, radius: radius);
    const startAngle = math.pi * 0.82;
    const sweepTotal = math.pi * 1.36;

    final trackPaint = Paint()
      ..color = palette.surface
      ..style = PaintingStyle.stroke
      ..strokeWidth = 13
      ..strokeCap = StrokeCap.round;
    canvas.drawArc(rect, startAngle, sweepTotal, false, trackPaint);

    final activePaint = Paint()
      ..color = accent
      ..style = PaintingStyle.stroke
      ..strokeWidth = 13
      ..strokeCap = StrokeCap.round;
    canvas.drawArc(rect, startAngle, sweepTotal * fraction, false, activePaint);

    _paintText(
      canvas,
      valueText,
      Offset(center.dx, center.dy - 4),
      TextStyle(color: palette.text, fontSize: 22, fontWeight: uiWeight(FontWeight.w700)),
      maxWidth: radius * 1.5,
    );
    if (label != null && label!.isNotEmpty) {
      _paintText(
        canvas,
        label!,
        Offset(center.dx, center.dy + 18),
        TextStyle(color: palette.muted, fontSize: 11.5),
        maxWidth: radius * 1.6,
      );
    }
  }

  @override
  bool shouldRepaint(covariant _GaugePainter old) => true;
}

class _ScatterPt {
  const _ScatterPt(this.x, this.y, this.color, {this.highlight = false});
  final double x;
  final double y;
  final Color color;
  final bool highlight;
}

class _ScatterPainter extends CustomPainter {
  _ScatterPainter({required this.points, this.xLabel, this.yLabel, required this.palette});
  final List<_ScatterPt> points;
  final String? xLabel;
  final String? yLabel;
  final BotSeatPalette palette;

  @override
  void paint(Canvas canvas, Size size) {
    const leftPad = 36.0;
    const rightPad = 12.0;
    const topPad = 14.0;
    const bottomPad = 24.0;
    final plot = Rect.fromLTRB(leftPad, topPad, size.width - rightPad, size.height - bottomPad);
    if (plot.width <= 0 || plot.height <= 0 || points.isEmpty) return;

    var minX = points.first.x, maxX = points.first.x, minY = points.first.y, maxY = points.first.y;
    for (final pt in points) {
      minX = math.min(minX, pt.x);
      maxX = math.max(maxX, pt.x);
      minY = math.min(minY, pt.y);
      maxY = math.max(maxY, pt.y);
    }
    if (maxX == minX) maxX += 1;
    if (maxY == minY) maxY += 1;

    final grid = Paint()
      ..color = palette.separator.withValues(alpha: 0.5)
      ..strokeWidth = 0.6;
    canvas.drawRect(plot, grid..style = PaintingStyle.stroke);
    for (final pt in points) {
      final px = plot.left + ((pt.x - minX) / (maxX - minX)) * plot.width;
      final py = plot.bottom - ((pt.y - minY) / (maxY - minY)) * plot.height;
      canvas.drawCircle(Offset(px, py), pt.highlight ? 5.5 : 4.0, Paint()..color = pt.color.withValues(alpha: 0.85));
    }
    final labelStyle = TextStyle(color: palette.muted, fontSize: 10);
    if (xLabel != null && xLabel!.isNotEmpty) {
      _paintText(canvas, xLabel!, Offset(plot.center.dx, size.height - 10), labelStyle, maxWidth: plot.width);
    }
    if (yLabel != null && yLabel!.isNotEmpty) {
      _paintText(canvas, yLabel!, Offset(plot.left - 4, topPad), labelStyle, maxWidth: 34, align: TextAlign.right);
    }
  }

  @override
  bool shouldRepaint(covariant _ScatterPainter old) => true;
}

class _RadarPainter extends CustomPainter {
  _RadarPainter({required this.names, required this.maxes, required this.series, required this.palette});
  final List<String> names;
  final List<double> maxes;
  final List<_ChartSeries> series;
  final BotSeatPalette palette;

  @override
  void paint(Canvas canvas, Size size) {
    final n = names.length;
    if (n < 3) return;
    final center = size.center(Offset.zero);
    final radius = math.min(size.width, size.height) / 2 - 26;
    if (radius <= 10) return;

    final web = Paint()
      ..color = palette.separator.withValues(alpha: 0.6)
      ..style = PaintingStyle.stroke
      ..strokeWidth = 0.7;
    for (var ring = 1; ring <= 3; ring++) {
      final r = radius * ring / 3;
      final path = Path();
      for (var i = 0; i < n; i++) {
        final angle = -math.pi / 2 + i * 2 * math.pi / n;
        final pt = Offset(center.dx + math.cos(angle) * r, center.dy + math.sin(angle) * r);
        if (i == 0) {
          path.moveTo(pt.dx, pt.dy);
        } else {
          path.lineTo(pt.dx, pt.dy);
        }
      }
      path.close();
      canvas.drawPath(path, web);
    }

    for (var i = 0; i < n; i++) {
      final angle = -math.pi / 2 + i * 2 * math.pi / n;
      final edge = Offset(center.dx + math.cos(angle) * radius, center.dy + math.sin(angle) * radius);
      canvas.drawLine(center, edge, web);
      final lbl = Offset(center.dx + math.cos(angle) * (radius + 14), center.dy + math.sin(angle) * (radius + 14));
      _paintText(canvas, names[i], lbl, TextStyle(color: palette.muted, fontSize: 10), maxWidth: 52);
    }

    for (final s in series) {
      final path = Path();
      for (var i = 0; i < n; i++) {
        final angle = -math.pi / 2 + i * 2 * math.pi / n;
        final v = i < s.values.length ? (s.values[i] / maxes[i]).clamp(0.0, 1.0) : 0.0;
        final pt = Offset(center.dx + math.cos(angle) * radius * v, center.dy + math.sin(angle) * radius * v);
        if (i == 0) {
          path.moveTo(pt.dx, pt.dy);
        } else {
          path.lineTo(pt.dx, pt.dy);
        }
      }
      path.close();
      canvas.drawPath(path, Paint()..color = s.color.withValues(alpha: 0.22));
      canvas.drawPath(
          path,
          Paint()
            ..color = s.color
            ..style = PaintingStyle.stroke
            ..strokeWidth = 1.8);
    }
  }

  @override
  bool shouldRepaint(covariant _RadarPainter old) => true;
}
