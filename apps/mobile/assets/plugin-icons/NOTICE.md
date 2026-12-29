# Plugin icons

`<plugin-key>.png` marks are copied from the BotSeat TypeScript implementation
(`OutcomeGo/packages/plugins/<plugin-key>/assets/icon.png`) and downscaled to 128px.
`webdav-nas.svg` is ours. Official storage connector brand marks (`google-drive.svg`,
`onedrive.svg`, `synology-nas.svg`, `fnos-nas.svg`, `smb-nas.svg`, `nfs-nas.svg`,
`dropbox.svg`, `box-drive.svg`, `alist-drive.svg`, `nextcloud-nas.svg`, `s3-storage.svg`,
`baidu-netdisk.png`, `aliyun-drive.png`) are fetched from official brand repositories,
App Store official app icons, Wikimedia Commons, and open-source icon sets. Product names
and logos are trademarks of their owners and appear only to identify the connected service.

Mobile copy: `flutter_svg` ignores `<style>` blocks, so `s3-storage.svg` and `smb-nas.svg`
have their CSS classes inlined as presentation attributes here; all other files are identical
to `apps/desktop/src/assets/plugin-icons`.
