---
title: Brains 使用规则
tags: [meta, guide]
---

# Brains 使用规则

## 路径与文件

- 路径是 vault 内相对路径，如 `notes/cache.md`、`inbox/idea.md`；按主题分目录，文件名即主题。
- 本地用 `bsx cat <path>` 读取，用 `bsx put <path> --from <file> --create` 新建文本或附件。连接服务器时也可用网页编辑或上传。
- 在正文里用 Markdown 相对链接（如 `[说明](topic.md)`）互链，信息面板会统计出链与反链。

## 保存与冲突（CAS）

- 每次保存都基于某个基线修订；两个人同时基于同一版本修改，**恰好一人成功，另一人收到 412 版本冲突**。
- 遇到修订冲突，用 `bsx stat <path> --json` 和 `bsx cat <path>` 读回最新版本，合并后以新修订执行 `bsx put <path> --from <file> --if-revision <rev>`。网页的冲突工作台也可比较两份内容。
- 网页端明确区分本地草稿与发布到服务器；发布按钮或 Ctrl/Cmd+Enter 才执行远端条件写。未发布的内容不能当成已同步；编辑器工具栏或更多菜单可查看未发布改动。

## 回收站与历史

- 删除是**墓碑**（tombstone）：文件进回收站，历史完整保留，随时恢复；恢复产生**新**修订（generation 只前进）。
- 用 `bsx history <path>` 查看旧修订，`bsx rm <path> --if-revision <rev>` 删除。恢复用 `bsx restore <path> --revision <要恢复的修订> --if-revision <当前修订>`。

## 搜索

- **字面**模式：大小写敏感的 UTF-8 子串匹配，结果标注是否完整；扫描预算耗尽时必须继续处理明确的不完整结果，不能声称全库无匹配。
- **FTS** 模式：英文按词元切分；**中文不做分词**（整段视作单个词元），中文内容检索优先用字面（literal）模式。速度快但依赖索引。
- **hybrid** 模式：字面 + FTS 加权倒数排名融合（`bsx search --mode hybrid`），每条命中带检索溯源（`literal#1,fts#2`）；语义检索槽位已预留，未接入时如实声明不可用。
- **元数据过滤**：`bsx ls --source index --status draft --type Decision --stale` 与搜索同参数可过滤 `status`/`type`/`trust`/`stale_after`（生命周期字段见 [记忆写作](memory-writing.md)）。
- 索引只是投影：需要重建时使用 `bsx reindex --all-pages`，检查失败项；不要为日常操作主动删除真实索引。

## 质量与检查点

- `bsx check`：只读质量报告——过期（stale_after）、机器生成未确认、推断缺出处、断链、脚注无来源；`--json` 供 agent 消费，发现问题时退出码 10。
- `bsx checkpoint show/update <scope>`：按目录约定维护 `<scope>/checkpoint.md`（目标/进行中/已交付/下一步），普通版本化文件、CAS 写入；新 scope 的 show 成功返回空正文，首次 update 用 `--create`，更新已有检查点用 `--if-revision`。

## 备份与恢复

- 原始备份包含完整 `vaults/{vault}/`（含format.json、HEAD、revision、blob），停止写入后复制，保留源库。跨runtime使用 `export/import --format archive`，不会复制认证秘密或数据库索引。
- archive恢复要求空目标或精确同历史前缀，本地用 `bsx init` 创建空目标，原生服务器用 `--no-seed` 启动；不能覆盖另一条历史。恢复失败后目标可能有合法前缀，重跑同一archive，最终实读全部历史及索引通过后再使用。
- `bsx import ./notes` 默认只创建或跳过相同文件，冲突不自动覆盖；普通import/export与sync只处理当前内容，不保留两端相同revision身份。
- 本地写入后：`bsx --profile local sync --remote-profile cloud`，再 `bsx --profile local sync --remote-profile cloud verify`；确认正文一致后用 `bsx profile use cloud --verify-with local` 验证索引并显式切换。先配置两端profile，不要把示例名称当成已有远端。
- 内容组织和来源保存见 [自包含记忆写作](memory-writing.md)，条件写与失败处理见 [AI协作守则](ai-guide.md)。
