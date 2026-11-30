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
- [inbox/README.md](inbox/README.md) —— 收件箱用法

## 本地开始

运行 `bsx profile list`，确认带星号的当前 profile 指向这个库。要操作另一个库，在每条命令的 `bsx` 后加 `--profile <名称>`。以下示例使用当前本地库。

```bash
bsx ls ""
printf '# 第一条笔记\n\n记录缓存策略。\n' | bsx put notes/first.md --create
bsx search 缓存 --mode literal
bsx cat notes/first.md
```

## 备份

运行 `bsx export ./archive --format archive`，将修订、正文和文件历史导出到新目录。在空目标库运行 `bsx import ./archive --format archive` 可以恢复这份备份。
