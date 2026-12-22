# 补充文档目录

本目录存放 `Spec 008`（LLM 多服务商网关、生图、网页工具与用量统计）的施工级协议参考与契约明细：

- [providers-and-contracts.md](providers-and-contracts.md)：
  - 38 个国内外与本地模型声明式服务商预设全量配置表与 7 个内置服务商定义；
  - 四大 LLM 协议（OpenAI Chat、OpenAI Responses、Anthropic Messages、Google Gemini / Interactions）流式事件映射、思考档位与错误分类对照表；
  - 7 家网页搜索提供商与 5 家网页抓取提供商请求/响应契约与错误映射表；
  - 生图工具契约（`GenerateImage`）、3 类生图适配器与离线语音转写 3 类提供商参数限制表；
  - HTTP `/api/v0/*`、Computer 控制面 `8790`、企业 Hub `/api/v1/*` 全部端点及企业空间门禁（`403 enterprise_model_managed_by_hub`）对照矩阵。
