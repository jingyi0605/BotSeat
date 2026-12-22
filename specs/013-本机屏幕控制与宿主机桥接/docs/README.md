# 补充文档目录

本目录存放与 `Spec 013：本机屏幕控制与宿主机桥接` 直接关联的协议规范、解密算法与验收材料。

## 文档清单

- [host-bridge-and-screen-protocol.md](host-bridge-and-screen-protocol.md) — **施工级线协议与接口参考**：包含宿主机注册/清理/中继 HTTP 契约、`HostMachineGrant` 与审批 API、`botseat-browser-network.v1` 12 字节帧协议、`HostScreen` 与 `botseat-screen-stream-v1` WebSocket 协议、macOS/Windows/Linux Chrome Cookie 解密细节、PG17 字段补充说明及全量错误码表。

## 后续联调补充建议

进入阶段 4 与阶段 5 真机验收时，可在本目录按带日期中文文件名补充：

- `YYYYMMDD-跨平台控屏与隐私遮挡真机验收记录.md`
- `YYYYMMDD-桌面与移动端浏览器出口压测与Failover记录.md`
- `YYYYMMDD-ChromeCookie跨平台解密实测记录.md`
