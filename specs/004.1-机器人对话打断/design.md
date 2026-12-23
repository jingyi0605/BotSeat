# 004.1 机器人对话打断设计

[需求](requirements.md) · [任务](tasks.md)

## 1 操作与目标（需求 1，任务 2）

ChatView 复用频道活动轮询，按 channelId、status、origin 和 routine 筛选。排除子代理、语音摘要和后台语音任务。单个目标按 createdAt、runId 降序选择。空输入框显示方形停止图标，群聊菜单区分当前和全部。单个请求调用 POST /api/v0/runs/{id}/cancel，整轮请求调用 POST /api/v0/channels/{id}/round/stop，携带点击时活动集合 expectedRunIds。

## 2 执行与并发（需求 2，任务 1）

沿用 PostgreSQL 的 runs、channel_rounds 和 channel_deliveries。取消写入终态，Worker 观察终态并放弃执行，写消息与结算时再次检查。群聊投递认领与停止互斥，停止当前沿用接力机制，停止整轮跳过剩余成员。单次取消与下一成员的唤醒作业在同一事务提交，远端清理失败不阻塞接力。整轮停止按点击时的运行标识限定根消息链，保留其他并发轮次。保留原有远端取消与子代理补偿，不撤回已提交的外部操作。

## 3 结果与验证（需求 3，任务 1 至 3）

以频道和目标标识区分在途请求，按服务端结果刷新活动与历史。历史接口按 runs.error 为 cancelled_by_user 返回 stoppedAt 时间列表，界面合并连续停止记录。处理 stale、backgroundWorkPending 和失败重试。以桌面组件测试、一次性 PG17 业务测试、独立复核验证全部需求，记录验证范围与未通过项。
