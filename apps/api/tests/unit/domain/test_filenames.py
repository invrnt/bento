from __future__ import annotations

import pytest

from bento.domain.filenames import sanitize_filename


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        ("photo.jpg", "photo.jpg"),
        ("../camera/photo.jpg", "photo.jpg"),
        ("/etc/passwd", "passwd"),
        ("folder/", "folder"),
        ("C:\\Users\\ana\\foto.jpg", "foto.jpg"),
        ("..\\..\\secrets\\key.txt", "key.txt"),
    ],
)
def test_directories_are_dropped(raw: str, expected: str) -> None:
    assert sanitize_filename(raw) == expected


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        ("bad\x00name.pdf", "badname.pdf"),
        ("tab\tand\nnewline.txt", "tabandnewline.txt"),
        ("del\x7fchar.txt", "delchar.txt"),
    ],
)
def test_control_characters_are_removed(raw: str, expected: str) -> None:
    assert sanitize_filename(raw) == expected


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        ("CON.txt", "_CON.txt"),
        ("con.txt", "_con.txt"),
        ("Con.Txt", "_Con.Txt"),
        ("CON.tar.gz", "_CON.tar.gz"),
        ("LPT1", "_LPT1"),
        ("com9.log", "_com9.log"),
        ("nul", "_nul"),
        ("COM10.txt", "COM10.txt"),
        ("CONSOLE.txt", "CONSOLE.txt"),
    ],
)
def test_windows_reserved_names_get_a_prefix(raw: str, expected: str) -> None:
    assert sanitize_filename(raw) == expected


@pytest.mark.parametrize(
    ("raw", "expected"),
    [
        ("  report.pdf  ", "report.pdf"),
        ("...report.pdf", "report.pdf"),
        ("report.pdf...", "report.pdf"),
        ("  .hidden.txt. ", "hidden.txt"),
        (".gitignore", "gitignore"),
    ],
)
def test_leading_and_trailing_dots_and_spaces_are_stripped(raw: str, expected: str) -> None:
    assert sanitize_filename(raw) == expected


@pytest.mark.parametrize("raw", ["", "   ", ".", "..", "...", "\x00\x1f", "../", "\\"])
def test_empty_result_falls_back_to_upload(raw: str) -> None:
    assert sanitize_filename(raw) == "upload"


def test_long_name_is_cut_to_255_characters_and_keeps_the_suffix() -> None:
    result = sanitize_filename("a" * 300 + ".tar.gz")

    assert len(result) == 255
    assert result.endswith(".tar.gz")
    assert result.startswith("a" * 248)


def test_long_name_without_suffix_is_cut_to_255_characters() -> None:
    assert sanitize_filename("b" * 300) == "b" * 255


def test_name_of_exactly_255_characters_is_unchanged() -> None:
    name = "c" * 251 + ".txt"

    assert len(name) == 255
    assert sanitize_filename(name) == name
