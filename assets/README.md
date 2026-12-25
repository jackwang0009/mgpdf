# assets

内置组件素材（标志、文字章）和内置模板，见方案 10.4、11.2、11.8。
危险品标志按 GB/T 191、IMDG、IATA DGR 绘制并经持证人员审核后方可入库（方案第 15 节），还没有加入。

## fonts

内置中文字体（黑体、宋体、楷体、仿宋）的清单、字表和许可全文；字体文件由 `scripts/build-fonts.ps1` 做出来，不入库。
见 `fonts/README.md`。

## templates

`templates/labels/` 是内置标签模板的定义，每个模板一个 JSON 文件（版面和字段见《货代业务规则》第 2 节）：

| 文件 | 模板 |
|---|---|
| `carton-mark.json` | 箱唛（主唛、侧唛），100×100 mm，两页 |
| `warehouse-receipt.json` | 进仓标签，100×100 mm |
| `air-cargo.json` | 空运货物标签，100×150 mm |
| `sorting.json` | 分拣标签（FBA 头程），100×150 mm |

模板不是预先做好的 PDF。定义用 `include_str!` 编进引擎（`engine/magpdf-engine/src/builtin.rs`），新建文档时引擎按定义
一项项放组件、画线，和用户自己放的一样；新建出来的文档没有撤销记录。加一个模板要同时改 `builtin.rs` 里的
`DEFINITIONS`（决定列出来的先后）。

定义的格式：

```json
{
  "id": "warehouse-receipt",
  "name": "进仓标签",
  "category": "标签",
  "page": [100, 100],
  "pages": [
    { "items": [
      { "type": "rule", "from": [3.8, 44], "to": [96.2, 44], "width": 0.3 },
      { "type": "text", "at": [8, 10.5], "params": { "content": "202608150001", "size": 34 } },
      { "type": "code128", "at": [8, 22.6], "params": { "content": "202608150001", "size": 51 } }
    ] }
  ]
}
```

- `id` 要和文件名一样；`page` 是页面宽、高（mm）；`pages` 每一项是一页，按顺序放。
- `at` 是组件左上角的位置，单位 mm，从页面左上角往右、往下量；`params` 和 `comp.place` 的参数一样
  （`content`、`size`、`ecLevel`、`color`、`border`、`dateFormat`、`extra`），不写的取组件的默认值（日期组件不写 `content`
  时新建那一天的日期）。`type` 是组件的类型名，或者 `rule`（一条横线或竖线，`from`、`to` 是两端，`width` 是线宽，单位 mm）。
- 每个组件的参数都按《组件参数定义》检查，一页最多一个序号组件；定义有错，引擎的单元测试会报出哪一页哪一项。
- 位置、字号是按版面排好的：每个组件离页边至少 3 mm，互不重叠，条码两侧留足静区。改定义之后跑
  `cargo test -p magpdf-engine builtin`，这些都会检查；想看画出来的样子，设环境变量 `MAGPDF_BUILTIN_PNG`
  为一个目录再跑同一条命令，每页会存成 200 dpi 的 PNG，旁边的 `.txt` 是每个对象的位置。
