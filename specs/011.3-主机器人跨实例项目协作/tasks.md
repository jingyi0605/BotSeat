# 任务清单 - 主机器人跨实例项目协作

状态：IN_PROGRESS

- [x] 1 本人机器人生成可复核草稿（需求 1，设计 1）
  - 状态：DONE
  - 验证：实例侧 project_collaboration_pg 的草稿幂等及所有者检查。
- [x] 2 主机器人工具与执行端授权（需求 2，设计 2）
  - 状态：DONE
  - 验证：工具契约校验及 cross_instance_tools_require_an_enterprise_primary。
- [x] 3 入站事件、去重、定向暂停（需求 3，设计 3）
  - 状态：DONE
  - 验证：实例侧 project_collaboration_pg 的回调、运行取消及隔离检查。
- [x] 4 企业协作窗口集成授权与任务卡片（需求 4，设计 4）
  - 状态：DONE
  - 验证：企业桌面端 10 个测试文件共 86 项通过，TypeScript 检查通过。
- [ ] 5 真实双实例和桌面端联调（需求 1 至 4，设计 1 至 4）
  - 状态：TODO
