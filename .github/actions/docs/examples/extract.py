"""Collect the ts blocks of Markdown files into one TypeScript file.

usage: extract.py OUT.ts FILE.md...

Each block becomes a function with `client` and `db` in scope, as the pages say.
A value a page leaves to the reader is declared for all its blocks by a comment:
<!-- ts-declare name: Type -->
A page without a block fails: its examples would silently stop being checked.
"""
import pathlib
import re
import sys

BLOCK = re.compile(r"^ *```ts\n(.*?)^ *```", re.S | re.M)
DECLARE = re.compile(r"<!-- ts-declare (.+?) -->")
IMPORT = re.compile(r"import (?:type )?\{([^}]*)\} from '@shamir/client';\n?")


def main():
    out = pathlib.Path(sys.argv[1])
    names = {"ShamirClient"}
    parts = []
    for page in map(pathlib.Path, sys.argv[2:]):
        text = page.read_text(encoding="utf-8")
        found = list(BLOCK.finditer(text))
        if not found:
            sys.exit(f"::error::{page}: no ts example")
        declared = "".join(f", {item}" for item in DECLARE.findall(text))
        for match in found:
            line = text.count("\n", 0, match.start()) + 2
            for listed in IMPORT.findall(match.group(1)):
                names |= {name.strip() for name in listed.split(",") if name.strip()}
            code = IMPORT.sub("", match.group(1))
            if code.strip():
                parts.append(
                    f"// {page.name}:{line}\n"
                    f"export async function example{len(parts)}"
                    f"(client: ShamirClient, db: DbHandle{declared}) "
                    # The inner block lets an example declare `client` or `db`.
                    f"{{\n{{\n{code}}}\n}}\n"
                )
    out.write_text(
        f"import {{ {', '.join(sorted(names))} }} from './index.js';\n"
        "type DbHandle = ReturnType<ShamirClient['db']>;\n" + "\n".join(parts),
        encoding="utf-8",
        newline="\n",
    )
    print(f"{len(parts)} examples")


if __name__ == "__main__":
    main()
