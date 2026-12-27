import 'package:botseat_mobile/features/settings/updates_sheet.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  group('OutcomeGo-aligned mobile updates helpers', () {
    test('SemVer ordering handles prerelease and stable releases accurately', () {
      final b4 = BotSeatSemVer.parse('v0.1.0-beta.4')!;
      final b5 = BotSeatSemVer.parse('0.1.0-beta.5')!;
      final stable = BotSeatSemVer.parse('0.1.0')!;

      expect(b4.compareTo(b5), lessThan(0));
      expect(b5.compareTo(stable), lessThan(0));
      expect(b5.normalized, '0.1.0-beta.5');
      expect(BotSeatSemVer.parse('invalid'), isNull);
    });

    test('server compatibility policy pins updates to newer client version', () {
      final upToDate = evaluateMobileServerCompatibility(
        clientVersion: '0.1.0-beta.5',
        serverVersion: '0.1.0-beta.5',
      );
      expect(upToDate.compatibility, MobileServerCompatibility.compatible);
      expect(upToDate.targetVersion, isNull);

      final recommended = evaluateMobileServerCompatibility(
        clientVersion: '0.1.0-beta.5',
        serverVersion: '0.1.0-beta.4',
      );
      expect(recommended.compatibility, MobileServerCompatibility.recommended);
      expect(recommended.targetVersion, '0.1.0-beta.5');
      expect(
        manualServerUpdateCommand(recommended.targetVersion),
        'botseat update --version 0.1.0-beta.5 --allow-prerelease',
      );
    });

    test('selectLocalizedMobileReleaseNotes returns only active locale and strips download tables', () {
      const notes = '''
## English
### Highlights
- English change

---

## 中文
### 重点变更
- 中文更新内容

---

## Client Downloads / 客户端下载
| Platform | Download |
''';
      final zh = selectLocalizedMobileReleaseNotes(notes, isZh: true);
      expect(zh, contains('中文更新内容'));
      expect(zh, isNot(contains('English change')));
      expect(zh, isNot(contains('Client Downloads')));

      final en = selectLocalizedMobileReleaseNotes(notes, isZh: false);
      expect(en, contains('English change'));
      expect(en, isNot(contains('中文更新内容')));
      expect(en, isNot(contains('Client Downloads')));
    });

    test('parseSha256FromManifest matches asset filename cleanly', () {
      final sha = 'b' * 64;
      final manifest = '$sha  *./BotSeat-0.1.0-beta.5-android.apk\n';
      expect(parseSha256FromManifest(manifest, 'BotSeat-0.1.0-beta.5-android.apk'), sha);
      expect(parseSha256FromManifest(manifest, 'other.apk'), isNull);
    });

    test('localizeMobileServerUpdateMessage and milestone map OutcomeGo phases', () {
      expect(
        localizeMobileServerUpdateMessage('Pulling BotSeat 0.1.0-beta.5 container images', isZh: true),
        '正在拉取 BotSeat 0.1.0-beta.5 容器镜像',
      );
      final milestone = resolveMobileServerUpdateMilestone('backing-up', null, isZh: true);
      expect(milestone.step, 2);
      expect(milestone.title, '正在备份数据');
      expect(milestone.rollingBack, isFalse);
    });
  });
}
