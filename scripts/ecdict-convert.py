#!/usr/bin/env python3
"""把 ECDICT（https://github.com/skywind3000/ECDICT，MIT 协议）的
ecdict.csv 转换为 translateapp 的本地词典文本格式。

用法：
    python3 scripts/ecdict-convert.py ecdict.csv ~/dictionaries/ecdict-en-zh.txt

输出每行一条：`word<TAB>释义`。同一单词的多个义项拆成多行，
translateapp 的词典解析器会自动把同一单词的多条释义合并显示；
音标（如果有）放在第一条释义前面：`word<TAB>/音标/ 释义`。

转换后在 config.toml 里声明即可使用：

    [[dictionaries]]
    name = "ECDICT 英汉词典"
    path = "~/dictionaries/ecdict-en-zh.txt"
    source_lang = "en"
    target_lang = "zh-CN"
"""
import csv
import re
import sys

# ECDICT 个别词条的释义很长，放开 csv 字段大小限制。
csv.field_size_limit(10 ** 8)

TAG_RE = re.compile(r"<[^>]+>")
WS_RE = re.compile(r"[ \t]+")


def clean_senses(text: str):
    """把原始释义清洗成义项列表：处理字面 \\n、去 HTML 标签、压缩空白。"""
    text = text.replace("\\n", "\n").replace("\\t", " ")
    text = TAG_RE.sub("", text)
    senses = []
    for part in text.split("\n"):
        part = WS_RE.sub(" ", part.replace("\t", " ").replace("\r", " ")).strip()
        if part:
            senses.append(part)
    return senses


def convert(src: str, dst: str) -> None:
    total = 0
    written = 0
    skipped = 0
    with open(src, newline="", encoding="utf-8") as fin, \
            open(dst, "w", encoding="utf-8") as fout:
        reader = csv.DictReader(fin)
        for row in reader:
            total += 1
            word = (row.get("word") or "").strip().replace("\t", " ")
            # 空词条，以及以 # 开头的词条（会被词典解析器当作注释）都跳过。
            if not word or word.startswith("#"):
                skipped += 1
                continue

            phonetic = (row.get("phonetic") or "").strip().strip("/[],").strip()
            # 优先用中文翻译列，缺失时退回英文释义列。
            content = (row.get("translation") or "").strip() or \
                (row.get("definition") or "").strip()
            senses = clean_senses(content)
            if not senses:
                skipped += 1
                continue

            if phonetic:
                fout.write(f"{word}\t/{phonetic}/ {senses[0]}\n")
                for sense in senses[1:]:
                    fout.write(f"{word}\t{sense}\n")
            else:
                for sense in senses:
                    fout.write(f"{word}\t{sense}\n")
            written += 1

    print(f"共 {total} 条，写入 {written} 条，跳过 {skipped} 条 -> {dst}")


if __name__ == "__main__":
    if len(sys.argv) != 3:
        print(__doc__)
        sys.exit(1)
    convert(sys.argv[1], sys.argv[2])