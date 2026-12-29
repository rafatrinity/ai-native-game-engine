#!/usr/bin/env python3
"""Valida fatos declarados nos docs contra o código (issue #72, fatia 2).

Fatos derivados do repositório, nunca de constante neste script:
- crates do workspace e arestas internas (Cargo.toml raiz + manifests);
- ferramentas MCP implementadas (`list_tools`) e declaradas sem
  implementação (dispatch) em `crates/mcp/src/lib.rs`;
- ferramentas do contrato (pares request/response em `schemas/mcp/v1/`);
- ADRs presentes em `docs/adr/`, conjunto completo e contínuo desde 0001;
- estado C0/C1 derivado das evidências versionadas declaradas abaixo
  (execução registrada + teste do loop; golden PNG + paridade de colisão
  + doc do gate visual), com conteúdo validado, não só existência:
  markdown com resultado identificável cujos hashes conferem campo a
  campo com a evidência bruta registrada, teste Rust executável fora
  de comentários/strings, PNG estruturalmente íntegro (chunks/CRC,
  IDAT/IEND, zlib e scanlines) com sha256 conferindo com o doc do
  gate — afirmação de fechamento sem evidência, ou evidência
  vazia/inválida, reprova.

Os docs auditados declaram esses fatos em prosa; divergência, declaração
ausente ou fonte ilegível reprova nomeando o fato (fail-closed).
"""

from __future__ import annotations

import binascii
import hashlib
import re
import struct
import sys
import zlib
import tomllib
from pathlib import Path

DOCS = {
    "README.md": "README.md",
    "SECURITY.md": "SECURITY.md",
    "overview": "docs/architecture/00-overview.md",
    "home": "docs/wiki/Home.md",
    "mcp": "docs/architecture/03-mcp-contract.md",
}


class FactError(Exception):
    pass


def _read(root: Path, rel: str, overrides: dict[str, str]) -> str:
    if rel in overrides:
        return overrides[rel]
    path = root / rel
    if not path.is_file():
        raise FactError(f"arquivo ausente: {rel}")
    return path.read_text(encoding="utf-8")


def _evidence_bytes(root: Path, rel: str) -> bytes | None:
    path = root / rel
    return path.read_bytes() if path.is_file() else None


def _evidence_text(root: Path, rel: str) -> str | None:
    data = _evidence_bytes(root, rel)
    if data is None:
        return None
    try:
        text = data.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise FactError(f"evidência inválida {rel}: não é UTF-8 ({exc})") from exc
    if not text.strip():
        raise FactError(f"evidência inválida {rel}: arquivo vazio")
    return text


# Campos de hash declarados no registro do C0: o resumo e a evidência
# bruta têm de concordar campo a campo, nos dois sentidos. Hash solto
# ou inventado em qualquer um dos lados reprova.
C0_HASH_FIELDS = (
    "ir_hash",
    "new_ir_hash",
    "world_state_hash",
    "simulation_result_hash",
    "state_hash",
)


def _declared_hashes(text: str) -> dict[str, set[str]]:
    """Hashes por campo declarado, atribuídos pela menção mais próxima
    anterior na mesma linha (tabela/bullet do resumo, JSON bruto e
    lista final da evidência)."""
    found: dict[str, set[str]] = {field: set() for field in C0_HASH_FIELDS}
    for line in text.splitlines():
        mentions = [
            (match.end(), match.group(1))
            for match in re.finditer(
                r"\b(" + "|".join(C0_HASH_FIELDS) + r")\b", line
            )
        ]
        for match in re.finditer(r"sha256:([0-9a-f]{64})", line):
            preceding = [m for m in mentions if m[0] <= match.start()]
            if preceding and match.start() - preceding[-1][0] <= 40:
                found[preceding[-1][1]].add(match.group(1))
    return found


def _check_recorded_run(root: Path, rel: str, evidence_rel: str) -> bool:
    text = _evidence_text(root, rel)
    evidence = _evidence_text(root, evidence_rel)
    if text is None or evidence is None:
        return False
    summary_hashes = _declared_hashes(text)
    evidence_hashes = _declared_hashes(evidence)
    for field in C0_HASH_FIELDS:
        if not summary_hashes[field]:
            raise FactError(
                f"evidência inválida {rel}: resultado identificável ausente "
                f"({field} com sha256 completo)"
            )
        # Resumo ⊆ evidência campo a campo. A igualdade campo a campo
        # não vale para ir_hash: na evidência bruta ele evolui após o
        # patch, e o resumo declara esse segundo valor como
        # new_ir_hash — por isso o sentido inverso é sobre a união
        # dos campos declarados, logo abaixo.
        if not summary_hashes[field] <= evidence_hashes[field]:
            raise FactError(
                f"evidência inválida {rel}: {field} do resumo "
                f"{sorted(summary_hashes[field] - evidence_hashes[field])} "
                f"não consta na evidência bruta {evidence_rel}"
            )
    declared = set().union(*summary_hashes.values())
    evidence_declared = set().union(*evidence_hashes.values())
    if not evidence_declared <= declared:
        raise FactError(
            f"evidência inválida {evidence_rel}: hash de campo declarado "
            f"ausente no resumo {rel}: "
            f"{sorted(evidence_declared - declared)}"
        )
    for orphan in sorted(set(re.findall(r"sha256:([0-9a-f]{64})", text)) - declared):
        raise FactError(
            f"evidência inválida {rel}: sha256 sem campo declarado "
            f"(sha256:{orphan})"
        )
    return True


_RAW_STRING = re.compile(r'(?:br|cr|r)(#*)"')
_CHAR_LITERAL = re.compile(
    r"'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.)|[^'\\\n])'"
)


def _strip_rust_non_code(text: str, rel: str) -> str:
    """Apaga comentários (linha e bloco aninhado) e literais de
    string/raw string/byte string/char, preservando quebras de linha.
    O que sobra é só código: #[test] dentro de comentário ou string
    não conta como teste executável."""
    out = list(text)
    size = len(text)

    def blank(start: int, end: int) -> None:
        for pos in range(start, end):
            if out[pos] != "\n":
                out[pos] = " "

    index = 0
    while index < size:
        pair = text[index : index + 2]
        if pair == "//":
            end = text.find("\n", index)
            end = size if end == -1 else end
            blank(index, end)
            index = end
        elif pair == "/*":
            depth = 1
            cursor = index + 2
            while cursor < size and depth:
                if text[cursor : cursor + 2] == "/*":
                    depth += 1
                    cursor += 2
                elif text[cursor : cursor + 2] == "*/":
                    depth -= 1
                    cursor += 2
                else:
                    cursor += 1
            if depth:
                raise FactError(
                    f"evidência inválida {rel}: comentário de bloco não fechado"
                )
            blank(index, cursor)
            index = cursor
        elif (
            (match := _RAW_STRING.match(text, index))
            and not (index and (text[index - 1].isalnum() or text[index - 1] == "_"))
        ):
            closing = '"' + match.group(1)
            end = text.find(closing, match.end())
            if end == -1:
                raise FactError(
                    f"evidência inválida {rel}: raw string não fechada"
                )
            end += len(closing)
            blank(index, end)
            index = end
        elif text[index] == '"' or (
            text[index] in "bc"
            and text[index + 1 : index + 2] == '"'
            and not (index and (text[index - 1].isalnum() or text[index - 1] == "_"))
        ):
            cursor = index + 1 if text[index] == '"' else index + 2
            while cursor < size:
                if text[cursor] == "\\":
                    cursor += 2
                elif text[cursor] == '"':
                    cursor += 1
                    break
                elif text[cursor] == "\n":
                    raise FactError(
                        f"evidência inválida {rel}: string não fechada"
                    )
                else:
                    cursor += 1
            else:
                raise FactError(f"evidência inválida {rel}: string não fechada")
            blank(index, cursor)
            index = cursor
        elif text[index] == "'" and (match := _CHAR_LITERAL.match(text, index)):
            blank(index, match.end())
            index = match.end()
        elif (
            text[index] == "b"
            and text[index + 1 : index + 2] == "'"
            and (match := _CHAR_LITERAL.match(text, index + 1))
            and not (index and (text[index - 1].isalnum() or text[index - 1] == "_"))
        ):
            blank(index, match.end())
            index = match.end()
        else:
            index += 1
    return "".join(out)


def _split_top_level(text: str) -> list[str]:
    """Divide por vírgulas fora de parênteses/colchetes."""
    parts: list[str] = []
    depth = 0
    start = 0
    for index, char in enumerate(text):
        if char in "([":
            depth += 1
        elif char in ")]":
            depth -= 1
        elif char == "," and depth == 0:
            parts.append(text[start:index])
            start = index + 1
    parts.append(text[start:])
    return [part.strip() for part in parts if part.strip()]


def _cfg_value(expr: str) -> bool | None:
    """Avalia expressão cfg em três valores: True/False prováveis ou
    None (depende de feature/target). any() é falso, all() é
    verdadeiro e test é verdadeiro no harness de testes; o resto é
    desconhecido e não prova que o item compila/executa."""
    expr = expr.strip()
    match = re.fullmatch(r"(any|all|not)\s*\((.*)\)", expr, re.DOTALL)
    if match:
        kind, inner = match.group(1), match.group(2)
        values = [_cfg_value(part) for part in _split_top_level(inner)]
        if kind == "not":
            if len(values) != 1 or values[0] is None:
                return None
            return not values[0]
        if kind == "any":
            if any(value is True for value in values):
                return True
            return False if all(value is False for value in values) else None
        if any(value is False for value in values):
            return False
        return True if all(value is True for value in values) else None
    if expr == "test":
        return True
    return None


def _attr_path(attr: str) -> tuple[str, str]:
    """Caminho do atributo e o restante (argumentos ou vazio)."""
    match = re.match(r"\s*([A-Za-z_][A-Za-z0-9_]*(?:\s*::\s*[A-Za-z_][A-Za-z0-9_]*)*)", attr)
    if not match:
        return "", attr.strip()
    path = re.sub(r"\s+", "", match.group(1))
    return path, attr[match.end() :].strip()


def _attr_verdict(attr: str) -> tuple[bool, bool]:
    """(é_teste_provável, desabilita_ou_não_prova_execução).

    Só o #[test] nativo conta: path exatamente "test", sem
    argumentos. Atributo namespaced (#[bogus::test], framework de
    teste) não é evidência — nenhum framework está permitido;
    permitir um exige decisão explícita registrada aqui."""
    path, rest = _attr_path(attr)
    leaf = path.rsplit("::", 1)[-1]
    if path == "test" and not rest:
        return True, False
    if leaf == "ignore":
        return False, True
    if path == "cfg":
        inner = rest[1:-1] if rest.startswith("(") and rest.endswith(")") else ""
        return False, _cfg_value(inner) is not True
    if path == "cfg_attr":
        inner = rest[1:-1] if rest.startswith("(") and rest.endswith(")") else ""
        parts = _split_top_level(inner)
        if len(parts) < 2:
            return False, True
        condition = _cfg_value(parts[0])
        if condition is False:
            return False, False
        is_test = False
        disabling = False
        for applied in parts[1:]:
            applied_test, applied_disabling = _attr_verdict(applied)
            if applied_test and condition is True:
                is_test = True
            elif applied_test or applied_disabling:
                # Condição desconhecida: não prova que o teste existe
                # nem que executa sem o atributo desabilitador.
                disabling = True
        return is_test, disabling
    return False, False


_DELIMITERS = {"(": ")", "[": "]", "{": "}"}


def _is_xid_start(char: str) -> bool:
    # Identificadores Rust seguem Unicode XID (mais "_"); o
    # isidentifier do Python segue a mesma base XID.
    return char == "_" or char.isidentifier()


def _is_xid_continue(char: str) -> bool:
    return ("x" + char).isidentifier()


def _parse_rust_ident(code: str, index: int) -> tuple[int, str] | None:
    """Identificador Rust (XID, com prefixo cru r# opcional)."""
    start = index
    if code.startswith("r#", index) and index + 2 < len(code):
        if _is_xid_start(code[index + 2]) and code[index + 2] != "_":
            start = index + 2
    if start >= len(code) or not _is_xid_start(code[start]):
        return None
    end = start + 1
    while end < len(code) and _is_xid_continue(code[end]):
        end += 1
    return end, code[start:end]


def _skip_ws(code: str, index: int) -> int:
    while index < len(code) and code[index].isspace():
        index += 1
    return index


def _macro_delimiter_at(code: str, index: int) -> int | None:
    """Posição do delimitador se há macro em index, senão None.

    Cobre macro_rules! nome (nome XID qualquer) e invocação por
    caminho simples (segmentos XID separados por ::, com :: inicial
    opcional), sempre seguidos de token tree delimitado."""
    cursor = index
    if code.startswith("::", cursor):
        cursor = _skip_ws(code, cursor + 2)
    parsed = _parse_rust_ident(code, cursor)
    if parsed is None:
        return None
    cursor, name = parsed
    if name == "macro_rules":
        cursor = _skip_ws(code, cursor)
        if cursor >= len(code) or code[cursor] != "!":
            return None
        cursor = _skip_ws(code, cursor + 1)
        parsed = _parse_rust_ident(code, cursor)
        if parsed is None:
            return None
        cursor = _skip_ws(code, parsed[0])
    else:
        while True:
            ahead = _skip_ws(code, cursor)
            if not code.startswith("::", ahead):
                cursor = ahead
                break
            parsed = _parse_rust_ident(code, _skip_ws(code, ahead + 2))
            if parsed is None:
                return None
            cursor = parsed[0]
        if cursor >= len(code) or code[cursor] != "!":
            return None
        cursor = _skip_ws(code, cursor + 1)
    if cursor < len(code) and code[cursor] in _DELIMITERS:
        return cursor
    return None


def _blank_macro_token_trees(code: str, rel: str) -> str:
    """Apaga token trees de macro_rules! e de invocações de macro.

    Política conservadora: o corpo de uma macro declarativa não é
    código executável — macro não invocada não gera teste algum — e
    teste gerado por invocação não é evidência direta, pois o
    validador não expande macros. Só #[test] escrito fora de macro
    conta. Strings/comentários já foram apagados antes, então os
    delimitadores restantes são estruturais."""
    out = list(code)
    size = len(code)
    index = 0
    while index < size:
        starts_ident = _is_xid_start(code[index]) or code.startswith(
            "::", index
        )
        if not starts_ident:
            index += 1
            continue
        if index and _is_xid_continue(code[index - 1]):
            index += 1
            continue
        delimiter = _macro_delimiter_at(code, index)
        if delimiter is None:
            parsed = _parse_rust_ident(code, index)
            index = parsed[0] if parsed else index + 1
            continue
        stack = [_DELIMITERS[code[delimiter]]]
        cursor = delimiter + 1
        while cursor < size and stack:
            char = code[cursor]
            if char in _DELIMITERS:
                stack.append(_DELIMITERS[char])
            elif char in ")]}":
                if char != stack[-1]:
                    raise FactError(
                        f"evidência inválida {rel}: delimitador de macro "
                        "desbalanceado"
                    )
                stack.pop()
            cursor += 1
        if stack:
            raise FactError(
                f"evidência inválida {rel}: token tree de macro não fechado"
            )
        for pos in range(index, cursor):
            if out[pos] != "\n":
                out[pos] = " "
        index = cursor
    return "".join(out)


def _attribute_groups(code: str) -> list[tuple[list[str], int]]:
    """Grupos de atributos consecutivos e a posição logo após eles."""
    groups: list[tuple[list[str], int]] = []
    index = 0
    while True:
        start = code.find("#[", index)
        if start == -1:
            return groups
        attrs: list[str] = []
        cursor = start
        while code[cursor : cursor + 2] == "#[":
            depth = 0
            end = cursor + 1
            while end < len(code):
                if code[end] == "[":
                    depth += 1
                elif code[end] == "]":
                    depth -= 1
                    if depth == 0:
                        break
                end += 1
            if end >= len(code):
                return groups
            attrs.append(code[cursor + 2 : end])
            cursor = end + 1
            while cursor < len(code) and code[cursor].isspace():
                cursor += 1
        groups.append((attrs, cursor))
        index = cursor


def _plain_fn_after_attrs(code: str, index: int) -> bool:
    """fn comum (visibilidade opcional) com nome XID e parâmetros.

    Só essa forma é executável pelo harness nativo de testes:
    async/unsafe/const/extern mudam chamada ou retorno e não
    contam como evidência, mesmo sob #[test]."""
    cursor = index
    parsed = _parse_rust_ident(code, cursor)
    if parsed is not None and parsed[1] == "pub":
        ahead = _skip_ws(code, parsed[0])
        if ahead < len(code) and code[ahead] == "(":
            depth = 0
            while ahead < len(code):
                if code[ahead] == "(":
                    depth += 1
                elif code[ahead] == ")":
                    depth -= 1
                    if depth == 0:
                        ahead += 1
                        break
                ahead += 1
            else:
                return False
        if ahead == parsed[0]:
            return False
        cursor = _skip_ws(code, ahead)
        parsed = _parse_rust_ident(code, cursor)
    if parsed is None or parsed[1] != "fn":
        return False
    cursor = parsed[0]
    if cursor >= len(code) or not code[cursor].isspace():
        return False
    parsed = _parse_rust_ident(code, _skip_ws(code, cursor))
    if parsed is None:
        return False
    cursor = _skip_ws(code, parsed[0])
    return cursor < len(code) and code[cursor] == "("


def _check_rust_test(root: Path, rel: str) -> bool:
    text = _evidence_text(root, rel)
    if text is None:
        return False
    code = _blank_macro_token_trees(_strip_rust_non_code(text, rel), rel)
    for attrs, after in _attribute_groups(code):
        if not _plain_fn_after_attrs(code, after):
            continue
        verdicts = [_attr_verdict(attr) for attr in attrs]
        if any(is_test for is_test, _ in verdicts) and not any(
            disabling for _, disabling in verdicts
        ):
            return True
    raise FactError(
        f"evidência inválida {rel}: nenhuma função de teste habilitada "
        "(#[test] nativo seguido de fn fora de comentários/strings e "
        "de macros, sem cfg(any()), atributo de ignorar ou cfg_attr "
        "desabilitador)"
    )


def _check_visual_gate_doc(root: Path, rel: str) -> tuple[int, int, str] | None:
    text = _evidence_text(root, rel)
    if text is None:
        return None
    match = re.search(
        r"c1_caixa_no_chao\.png`\s*\((\d+)×(\d+),\s*sha256\s*`([0-9a-f]{64})`\)",
        text,
    )
    if not match:
        raise FactError(
            f"evidência inválida {rel}: golden do C1 sem dimensões/sha256 "
            "declarados (c1_caixa_no_chao.png)"
        )
    return int(match.group(1)), int(match.group(2)), match.group(3)


def _check_golden_png(
    root: Path, rel: str, expected: tuple[int, int, str] | None
) -> bool:
    data = _evidence_bytes(root, rel)
    if data is None:
        return False
    if expected is None:
        raise FactError(
            f"evidência inválida {rel}: sem doc do gate para conferir "
            "dimensões/sha256 esperados"
        )
    width, height, sha256 = expected
    if hashlib.sha256(data).hexdigest() != sha256:
        raise FactError(
            f"evidência inválida {rel}: sha256 diverge do doc do gate"
        )

    def invalid(reason: str) -> FactError:
        return FactError(f"evidência inválida {rel}: {reason}")

    if not data.startswith(b"\x89PNG\r\n\x1a\n"):
        raise invalid("assinatura PNG ausente")

    # Sequência completa de chunks: tamanhos dentro do arquivo, CRC de
    # todos, IHDR primeiro e único, IDAT presente e contíguo, IEND por
    # último sem truncamento nem lixo depois dele.
    chunks: list[tuple[bytes, bytes]] = []
    offset = 8
    while offset < len(data):
        if offset + 8 > len(data):
            raise invalid("chunk truncado (cabeçalho incompleto)")
        length = struct.unpack(">I", data[offset : offset + 4])[0]
        kind = data[offset + 4 : offset + 8]
        if length > 0x7FFFFFFF:
            raise invalid(f"chunk {kind!r} com tamanho acima do limite PNG")
        if not all(65 <= byte <= 90 or 97 <= byte <= 122 for byte in kind):
            raise invalid(f"tipo de chunk inválido {kind!r}")
        if not 65 <= kind[2] <= 90:
            raise invalid(f"chunk {kind.decode()} com bit reservado inválido")
        end = offset + 8 + length
        if end + 4 > len(data):
            raise invalid(f"chunk {kind.decode()} truncado")
        payload = data[offset + 8 : end]
        crc = struct.unpack(">I", data[end : end + 4])[0]
        if binascii.crc32(kind + payload) & 0xFFFFFFFF != crc:
            raise invalid(f"CRC do chunk {kind.decode()} não confere")
        chunks.append((kind, payload))
        offset = end + 4
        if kind == b"IEND":
            break
    if offset != len(data):
        raise invalid("lixo após o IEND")
    kinds = [kind for kind, _ in chunks]
    if not kinds or kinds[0] != b"IHDR" or len(chunks[0][1]) != 13:
        raise invalid("primeiro chunk não é IHDR de 13 bytes")
    if kinds.count(b"IHDR") != 1:
        raise invalid("IHDR duplicado")
    if kinds[-1] != b"IEND" or chunks[-1][1]:
        raise invalid("IEND ausente ou com payload")
    if kinds.count(b"IEND") != 1:
        raise invalid("IEND duplicado")
    if b"IDAT" not in kinds:
        raise invalid("IDAT ausente")
    first_idat = kinds.index(b"IDAT")
    last_idat = len(kinds) - 1 - kinds[::-1].index(b"IDAT")
    if any(kind != b"IDAT" for kind in kinds[first_idat : last_idat + 1]):
        raise invalid("chunks IDAT não contíguos")
    known_critical = {b"IHDR", b"PLTE", b"IDAT", b"IEND"}
    for kind in kinds:
        if 65 <= kind[0] <= 90 and kind not in known_critical:
            raise invalid(f"chunk crítico desconhecido {kind.decode()}")

    ihdr = chunks[0][1]
    actual_width, actual_height = struct.unpack(">II", ihdr[:8])
    if not 1 <= actual_width <= 0x7FFFFFFF or not 1 <= actual_height <= 0x7FFFFFFF:
        raise invalid(
            f"IHDR com dimensões inválidas {actual_width}×{actual_height} "
            "(largura e altura devem estar entre 1 e 2^31-1)"
        )
    if not 1 <= width <= 0x7FFFFFFF or not 1 <= height <= 0x7FFFFFFF:
        raise invalid(
            f"doc do gate declara dimensões inválidas {width}×{height} "
            "(largura e altura devem estar entre 1 e 2^31-1)"
        )
    if (actual_width, actual_height) != (width, height):
        raise invalid(
            f"IHDR {actual_width}×{actual_height}, "
            f"doc do gate declara {width}×{height}"
        )
    bit_depth, color_type, compression, filter_method, interlace = ihdr[8:13]
    channels = {0: 1, 2: 3, 3: 1, 4: 2, 6: 4}
    valid_depths = {
        0: {1, 2, 4, 8, 16},
        2: {8, 16},
        3: {1, 2, 4, 8},
        4: {8, 16},
        6: {8, 16},
    }
    if color_type not in channels or bit_depth not in valid_depths[color_type]:
        raise invalid(
            f"IHDR com bit depth {bit_depth} / color type {color_type} inválidos"
        )
    if compression != 0 or filter_method != 0 or interlace not in (0, 1):
        raise invalid("IHDR com compressão/filtro/interlace inválidos")
    if color_type == 3 and b"PLTE" not in kinds[:first_idat]:
        raise invalid("color type 3 sem PLTE antes do IDAT")
    if color_type in (0, 4) and b"PLTE" in kinds:
        raise invalid(f"PLTE proibido para color type {color_type}")
    if kinds.count(b"PLTE") > 1:
        raise invalid("PLTE duplicado")

    # Fluxo zlib íntegro e scanlines coerentes com as dimensões.
    bits_per_pixel = channels[color_type] * bit_depth

    def scanline_bytes(pass_width: int, pass_height: int) -> int:
        if not pass_width or not pass_height:
            return 0
        return pass_height * (1 + (pass_width * bits_per_pixel + 7) // 8)

    if interlace == 0:
        passes = [(width, height)]
    else:
        passes = [
            (
                (width - x_start + x_step - 1) // x_step if width > x_start else 0,
                (height - y_start + y_step - 1) // y_step if height > y_start else 0,
            )
            for x_start, y_start, x_step, y_step in (
                (0, 0, 8, 8),
                (4, 0, 8, 8),
                (0, 4, 4, 8),
                (2, 0, 4, 4),
                (0, 2, 2, 4),
                (1, 0, 2, 2),
                (0, 1, 1, 2),
            )
        ]
    expected_raw = sum(scanline_bytes(w, h) for w, h in passes)
    compressed = b"".join(payload for kind, payload in chunks if kind == b"IDAT")
    inflater = zlib.decompressobj()
    try:
        raw = inflater.decompress(compressed, expected_raw + 1)
    except zlib.error as exc:
        raise invalid(f"fluxo zlib do IDAT inválido ({exc})") from exc
    if len(raw) > expected_raw or inflater.unconsumed_tail:
        raise invalid(
            f"scanlines excedem o esperado para {width}×{height} "
            f"(>{expected_raw} bytes)"
        )
    if not inflater.eof:
        raise invalid("fluxo zlib do IDAT truncado")
    if inflater.unused_data:
        raise invalid("lixo após o fim do fluxo zlib no IDAT")
    if len(raw) != expected_raw:
        raise invalid(
            f"scanlines com {len(raw)} bytes, esperado {expected_raw} "
            f"para {width}×{height}"
        )
    cursor = 0
    for pass_width, pass_height in passes:
        if not pass_width or not pass_height:
            continue
        row_bytes = 1 + (pass_width * bits_per_pixel + 7) // 8
        for _ in range(pass_height):
            if raw[cursor] > 4:
                raise invalid(f"filtro de scanline inválido ({raw[cursor]})")
            cursor += row_bytes
    return True


def _milestones(root: Path) -> dict[str, bool]:
    gate = _check_visual_gate_doc(root, "docs/architecture/07-visual-gate.md")
    return {
        "C0": _check_recorded_run(
            root,
            "docs/architecture/c0-execucao-registrada.md",
            "docs/architecture/c0-execucao-registrada-evidencia.md",
        )
        and _check_rust_test(root, "crates/mcp/tests/c0_loop.rs"),
        "C1": gate is not None
        and _check_golden_png(
            root, "crates/render/tests/golden/c1_caixa_no_chao.png", gate
        )
        and _check_rust_test(root, "crates/mcp/tests/collision_parity.rs"),
    }


def derive_facts(root: Path) -> dict:
    try:
        workspace = tomllib.loads(_read(root, "Cargo.toml", {}))
        members = workspace["workspace"]["members"]
    except (KeyError, TypeError, tomllib.TOMLDecodeError) as exc:
        raise FactError(f"Cargo.toml do workspace ilegível: {exc}") from exc
    if not members:
        raise FactError("workspace sem crates declaradas")

    workspace_deps = workspace.get("workspace", {}).get("dependencies", {})
    crates: dict[str, str] = {}  # diretório -> nome do pacote
    edges: set[tuple[str, str]] = set()  # pacote -> pacote (produção)
    for member in members:
        manifest_rel = f"{member}/Cargo.toml"
        try:
            manifest = tomllib.loads(_read(root, manifest_rel, {}))
            package = manifest["package"]["name"]
        except (KeyError, TypeError, tomllib.TOMLDecodeError) as exc:
            raise FactError(f"manifest ilegível {manifest_rel}: {exc}") from exc
        crates[member.removeprefix("crates/")] = package
        tables = [manifest.get("dependencies", {})]
        for target in manifest.get("target", {}).values():
            if isinstance(target, dict):
                tables.append(target.get("dependencies", {}))
        for table in tables:
            for key, dep in table.items():
                if isinstance(dep, dict) and dep.get("workspace") is True:
                    dep = workspace_deps.get(key, {})
                if isinstance(dep, dict) and "path" in dep:
                    edges.add((package, dep.get("package", key)))
    packages = set(crates.values())
    for source, target in edges:
        if target not in packages:
            raise FactError(f"aresta interna para pacote desconhecido: {source} -> {target}")

    mcp_src = _read(root, "crates/mcp/src/lib.rs", {})
    list_match = re.search(r"pub fn list_tools\(\).*?\n\}", mcp_src, re.S)
    if not list_match:
        raise FactError("list_tools não encontrado em crates/mcp/src/lib.rs")
    implemented = re.findall(r'\{"name":"([a-z_]+)"', list_match.group(0))
    if not implemented or len(set(implemented)) != len(implemented):
        raise FactError("ferramentas implementadas ilegíveis ou duplicadas em list_tools")
    dispatch = re.search(r"pub fn dispatch_tool\(.*?\n\}", mcp_src, re.S)
    if not dispatch:
        raise FactError("dispatch_tool não encontrado em crates/mcp/src/lib.rs")
    # Braço do dispatch cujo corpo devolve *_NOT_IMPLEMENTED: um ou
    # mais nomes em alternância. O corpo é o trecho até o próximo
    # braço. Desde o export_build (issue #13) nenhum braço assim
    # existe e zero não implementadas é o fato — mas ele só é aceito
    # porque implemented == contract é conferido logo abaixo
    # (fail-closed: ferramenta do contrato fora de list_tools sem
    # braço *_NOT_IMPLEMENTED reprova na divergência de conjuntos).
    arms = list(
        re.finditer(r'((?:"[a-z_]+")(?:\s*\|\s*"[a-z_]+")*)\s*=>', dispatch.group(0))
    )
    not_implemented = []
    for index, arm in enumerate(arms):
        end = arms[index + 1].start() if index + 1 < len(arms) else len(dispatch.group(0))
        if "_NOT_IMPLEMENTED" in dispatch.group(0)[arm.end() : end]:
            not_implemented = re.findall(r'"([a-z_]+)"', arm.group(1))
            break

    schema_dir = root / "schemas/mcp/v1"
    if not schema_dir.is_dir():
        raise FactError("schemas/mcp/v1 ausente")
    requests = {s.name.removesuffix(".request.schema.json") for s in schema_dir.glob("*.request.schema.json")}
    responses = {s.name.removesuffix(".response.schema.json") for s in schema_dir.glob("*.response.schema.json")}
    for orphan in sorted(requests - responses):
        raise FactError(f"schema sem par response: {orphan}.request.schema.json")
    for orphan in sorted(responses - requests):
        raise FactError(f"schema sem par request: {orphan}.response.schema.json")
    contract = {name.replace("-", "_") for name in requests}
    if set(implemented) | set(not_implemented) != contract:
        raise FactError(
            "código e schemas divergem: "
            f"implementadas={sorted(implemented)} não implementadas={sorted(not_implemented)} "
            f"contrato={sorted(contract)}"
        )

    adr_dir = root / "docs/adr"
    adr_ids = [int(p.name[:4]) for p in adr_dir.glob("[0-9][0-9][0-9][0-9]-*.md")]
    if not adr_ids:
        raise FactError("nenhum ADR em docs/adr/")
    if len(set(adr_ids)) != len(adr_ids):
        raise FactError(f"IDs de ADR duplicados: {sorted(adr_ids)}")
    missing = [f"{i:04d}" for i in range(1, max(adr_ids) + 1) if i not in adr_ids]
    if missing:
        raise FactError(f"ADR intermediário ausente: {', '.join(missing)}")
    milestones = _milestones(root)
    return {
        "crates": crates,
        "packages": packages,
        "edges": edges,
        "implemented": implemented,
        "not_implemented": not_implemented,
        "contract": contract,
        "adr_max": f"{max(adr_ids):04d}",
        "milestones": milestones,
    }


def _numbers(pattern: str, text: str) -> list[int]:
    return [int(value) for value in re.findall(pattern, text)]


def check_docs(root: Path, overrides: dict[str, str] | None = None) -> list[str]:
    overrides = overrides or {}
    facts = derive_facts(root)
    texts = {key: _read(root, rel, overrides) for key, rel in DOCS.items()}
    errors: list[str] = []

    def expect_numbers(doc: str, pattern: str, expected: int, fact: str, required: bool):
        found = _numbers(pattern, texts[doc])
        if required and not found:
            errors.append(f"{DOCS[doc]}: fato ausente ({fact}); esperado {expected}")
        for value in found:
            if value != expected:
                errors.append(
                    f"{DOCS[doc]}: {fact} declara {value}, código diz {expected}"
                )

    for doc in ("README.md", "SECURITY.md", "overview", "home"):
        expect_numbers(doc, r"(\d+) crates", len(facts["crates"]), "número de crates", True)
    for doc in ("README.md", "overview", "home"):
        expect_numbers(
            doc,
            r"ADRs? 0001–(\d{4})",
            int(facts["adr_max"]),
            "maior ADR",
            True,
        )
        expect_numbers(
            doc,
            r"(\d+) ferramentas declaradas",
            len(facts["contract"]),
            "ferramentas declaradas no contrato MCP",
            doc != "overview",
        )
        expect_numbers(
            doc,
            r"(\d+) implementadas",
            len(facts["implemented"]),
            "ferramentas MCP implementadas",
            True,
        )


    # Identidade, não só contagem: conjuntos declarados == fontes reais.
    def expect_set(doc: str, pattern: str, expected: set, fact: str, required: bool = True):
        match = re.search(pattern, texts[doc], re.S)
        if not match:
            if required:
                errors.append(f"{DOCS[doc]}: identidade ausente ({fact})")
            return
        declared = set(re.findall(r"`([a-z][a-z0-9_-]*)`", match.group(1)))
        if declared != expected:
            errors.append(
                f"{DOCS[doc]}: identidade de {fact} declara {sorted(declared)}, "
                f"código diz {sorted(expected)}"
            )

    for doc in ("README.md", "SECURITY.md", "home"):
        expect_set(doc, r"\d+ crates[^()]*\(([^)]*)\)", facts["packages"], "crates")
    for doc in ("README.md", "overview", "home"):
        expect_set(
            doc,
            r"\d+ implementadas\s*\(([^)]*)\)",
            set(facts["implemented"]),
            "ferramentas implementadas",
        )
        # Com zero não implementadas (9/9 desde a issue #13) a frase
        # com lista não existe nos docs; se existir nomeando alguma
        # ferramenta, a identidade diverge do conjunto vazio e reprova.
        expect_set(
            doc,
            r"\d+ declaradas? sem implementação\s*\(([^)]*)\)",
            set(facts["not_implemented"]),
            "ferramentas declaradas sem implementação",
            required=bool(facts["not_implemented"]),
        )

    # Estado C0/C1: afirmação de fechamento exige evidência versionada,
    # e evidência presente exige a afirmação nas superfícies de status.
    claims = {
        "README.md": r"C0 e C1 fechados",
        "SECURITY.md": r"C0/C1 fechados",
        "home": r"C0 e C1 fechados",
        "overview": r"C0 fechado.*C1 fechado",
    }
    for doc, pattern in claims.items():
        claimed = re.search(pattern, texts[doc], re.S) is not None
        for name, evidenced in facts["milestones"].items():
            if claimed and not evidenced:
                errors.append(
                    f"{DOCS[doc]}: afirma {name} fechado sem evidência versionada"
                )
            if evidenced and not claimed:
                errors.append(
                    f"{DOCS[doc]}: evidência de {name} existe, afirmação ausente"
                )

    # Overview: bullets de crates == workspace; planejados não existem ainda.
    overview = texts["overview"]
    bullets = dict(
        re.findall(r"^- `crates/([a-z]+)` \(`(engine-[a-z]+)`\)", overview, re.M)
    )
    if bullets != facts["crates"]:
        errors.append(
            "overview: bullets de crates (diretório -> pacote) "
            f"{sorted(bullets.items())} != workspace {sorted(facts['crates'].items())}"
        )
    planned = re.search(r"### Módulos planejados.*?\n(.*?)\n\n- `crates/", overview, re.S)
    if not planned:
        errors.append("overview: seção de módulos planejados ausente")
    else:
        for name in re.findall(r"(engine-[a-z]+)", planned.group(1)):
            if name in facts["packages"]:
                errors.append(f"overview: {name} listado como planejado, mas já existe")

    # Overview: grafo mermaid == arestas internas de produção.
    graph = re.search(r"## Fronteiras Permanentes.*?```mermaid(.*?)```", overview, re.S)
    if not graph:
        errors.append("overview: grafo de fronteiras ausente")
        graph_text = ""
    else:
        graph_text = graph.group(1)
    nodes = dict(re.findall(r'([A-Z]+)\["(engine-[a-z]+)<br/>', graph_text))
    if set(nodes.values()) != facts["packages"]:
        errors.append(
            "overview: nós do grafo "
            f"{sorted(nodes.values())} != crates {sorted(facts['packages'])}"
        )
    declared_edges = set()
    for source, target in re.findall(r"^\s+([A-Z]+) --> ([A-Z]+)$", graph_text, re.M):
        if source not in nodes or target not in nodes:
            errors.append(f"overview: aresta com nó desconhecido {source} --> {target}")
        else:
            declared_edges.add((nodes[source], nodes[target]))
    if declared_edges != facts["edges"]:
        errors.append(
            "overview: grafo de dependências diverge dos manifests; "
            f"só no doc={sorted(declared_edges - facts['edges'])} "
            f"só no código={sorted(facts['edges'] - declared_edges)}"
        )

    # Contrato MCP: tabela == schemas; listas de estado == código.
    mcp_doc = texts["mcp"]
    table_tools = set(re.findall(r"^\| `([a-z_]+)` \|", mcp_doc, re.M))
    if table_tools != facts["contract"]:
        errors.append(
            f"03-mcp-contract: tabela {sorted(table_tools)} != schemas {sorted(facts['contract'])}"
        )
    for label, expected in (
        ("Implementadas e expostas", set(facts["implemented"])),
        ("Declaradas no", set(facts["not_implemented"])),
    ):
        match = re.search(rf"{label}.*?\n\n", mcp_doc, re.S)
        if not match:
            errors.append(f"03-mcp-contract: declaração de estado ausente ({label}…)")
            continue
        named = set(re.findall(r"`([a-z_]+)`", match.group(0))) & facts["contract"]
        if named != expected:
            errors.append(
                f"03-mcp-contract: estado '{label}' declara {sorted(named)}, "
                f"código diz {sorted(expected)}"
            )
    return errors


def main() -> int:
    root = Path(__file__).resolve().parents[2]
    try:
        errors = check_docs(root)
    except FactError as exc:
        print(f"FALHA docs-facts: {exc}")
        return 1
    if errors:
        print("FALHA docs-facts — documentação diverge do código:")
        for error in errors:
            print(f"- {error}")
        return 1
    print("Docs factuais OK: crates, ferramentas MCP, ADRs e grafo conferem com o código.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
