from tinydate import parse_date


def test_parse_simple():
    assert parse_date("2024-03-01") == (2024, 3, 1)


def test_parse_strips_spaces():
    assert parse_date(" 2023-12-31 ") == (2023, 12, 31)
