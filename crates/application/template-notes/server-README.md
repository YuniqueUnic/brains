---
title: Brains
tags: [meta]
---

# Brains

**可读、可版本化、可恢复的知识库 —— 纯文件进、纯文件出，每个修订都被保留。**

把这页维护成你自己的目录索引。添加主题后，在这里链接常用笔记。以下指南可供查阅。

- [docs/brains-guide.md](docs/brains-guide.md) —— 日常使用规则（路径、保存/冲突、回收站、搜索与元数据过滤、质量检查、检查点、备份）
- [docs/ai-guide.md](docs/ai-guide.md) —— AI 协作守则（给 AI agent 的操作约定）
- [docs/memory-writing.md](docs/memory-writing.md) —— 自包含记忆、来源摘录、自己的解释与可复用整理提示词
- [docs/http-api.md](docs/http-api.md) —— 服务端 HTTP 请求、分页与认证
- [inbox/README.md](inbox/README.md) —— 收件箱用法

## 三分钟上手

```bash
# Web 界面：直接用浏览器打开本服务地址，粘贴 token 登录
# CLI使用独立配置；把地址换为当前服务，在安全环境中读入凭据后通过标准输入登录。
bsx profile add server --url http://127.0.0.1:45800
printf '%s' "$SERVER_TOKEN" | bsx --profile server login --stdin-token
bsx --profile server ls ""
printf '# 第一条笔记\n\n记录缓存策略。\n' | bsx --profile server put notes/first.md --create
bsx --profile server search 缓存
```

## 备份

原始备份要保存完整 `vaults/{vault}/`，包含format.json、HEAD、revision与blob；备份窗口应停止写入。跨runtime完整迁移使用 `bsx export ./archive --format archive` 与目标profile的 `import ./archive --format archive`。索引（SQLite/D1）只是投影，可用 `bsx reindex --all-pages` 分页重建；原始备份与CLI archive的目录格式不同，不能混用。
