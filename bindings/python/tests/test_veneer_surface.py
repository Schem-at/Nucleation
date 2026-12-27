"""Everything hand-written in the package is typed, described and exported.

Reads the sources, so it also covers the parts a feature-subset wheel leaves
out, and runs without a wheel.
"""

import ast
from pathlib import Path

import pytest

PACKAGE = Path(__file__).parents[1] / "nucleation"
MODULES = sorted(p for p in PACKAGE.glob("*.py") if p.name != "__init__.py")


def _public_functions(tree):
    """``(dotted name, node, is_method)`` for every public def."""
    for node in tree.body:
        if isinstance(node, ast.FunctionDef) and not node.name.startswith("_"):
            yield node.name, node, False
        elif isinstance(node, ast.ClassDef) and not node.name.startswith("_"):
            for item in node.body:
                if isinstance(item, ast.FunctionDef) and (
                    not item.name.startswith("_") or item.name.startswith("__")
                ):
                    yield "%s.%s" % (node.name, item.name), item, True


def _bare_generics(annotation):
    """Containers with no element type, which --strict users are told about."""
    inner = {id(n.value) for n in ast.walk(annotation) if isinstance(n, ast.Subscript)}
    for node in ast.walk(annotation):
        if isinstance(node, ast.Constant) and isinstance(node.value, str):
            yield from _bare_generics(ast.parse(node.value, mode="eval").body)
        elif (
            isinstance(node, ast.Name)
            and node.id in {"tuple", "list", "dict", "set", "Tuple", "List", "Dict", "Mapping"}
            and id(node) not in inner
        ):
            yield node.id


@pytest.mark.parametrize("path", MODULES, ids=lambda p: p.stem)
def test_public_api_is_annotated_and_documented(path):
    tree = ast.parse(path.read_text())
    problems = [] if ast.get_docstring(tree) else ["module has no docstring"]
    for node in tree.body:
        if isinstance(node, ast.ClassDef) and not node.name.startswith("_"):
            if not ast.get_docstring(node):
                problems.append("%s has no docstring" % node.name)
    for name, node, is_method in _public_functions(tree):
        dunder = node.name.startswith("__")
        if not dunder and not ast.get_docstring(node):
            problems.append("%s has no docstring" % name)
        if node.returns is None:
            problems.append("%s has no return type" % name)
        args = node.args.posonlyargs + node.args.args + node.args.kwonlyargs
        static = any(getattr(d, "id", "") == "staticmethod" for d in node.decorator_list)
        if is_method and not static:
            args = args[1:]
        args += [a for a in (node.args.vararg, node.args.kwarg) if a]
        for arg in args:
            if arg.annotation is None:
                problems.append("%s: %s has no type" % (name, arg.arg))
        for annotation in [a.annotation for a in args] + [node.returns]:
            if annotation is not None:
                problems += ["%s: bare %s" % (name, g) for g in _bare_generics(annotation)]
    assert problems == []


def _imports(path):
    """``module -> names`` for the relative imports of ``path``."""
    found = {}
    for node in ast.walk(ast.parse(path.read_text())):
        if isinstance(node, ast.ImportFrom) and node.level == 1 and node.module:
            found.setdefault(node.module, set()).update(a.name for a in node.names)
    return found


def test_package_and_stub_export_the_same_names():
    runtime, stub = (_imports(PACKAGE / name) for name in ("__init__.py", "__init__.pyi"))
    assert runtime == stub


def test_public_helpers_are_exported():
    exported = _imports(PACKAGE / "__init__.py")
    for module in ("helpers", "arrays", "processing"):
        tree = ast.parse((PACKAGE / (module + ".py")).read_text())
        public = {
            node.name
            for node in tree.body
            if isinstance(node, (ast.FunctionDef, ast.ClassDef)) and not node.name.startswith("_")
        }
        assert public - exported[module] == set(), module
