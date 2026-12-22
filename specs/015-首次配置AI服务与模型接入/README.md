# 015 首次配置 AI 服务与模型接入

状态：实施中

在现有三步初始化的第一步，还原 OutcomeGo 的完整 AI 接入体验。保留 BotSeat 的液态玻璃界面、个人空间服务端存储和企业模型边界。参见[需求](requirements.md)、[设计](design.md)与[任务及验证](tasks.md)。

参考行为来自 OutcomeGo 桌面端的 `onboarding.tsx`、`use-model-setup.ts`、`settings/add-provider-dialog.tsx` 和 `setup/`。实现依赖本仓库的 Spec 008、011、012，不依赖外部仓库运行。
