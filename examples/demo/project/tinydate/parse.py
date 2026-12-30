"""Parsing of ISO-like calendar dates."""

from tinydate.errors import DateError

DAYS_IN_MONTH = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31]


def is_leap_year(year):
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2 and is_leap_year(year):
        return 29
    return DAYS_IN_MONTH[month - 1]


def parse_date(text):
    """Parse 'YYYY-MM-DD' into a (year, month, day) tuple."""
    parts = text.strip().split("-")
    if len(parts) != 3:
        raise DateError("expected YYYY-MM-DD, got %r" % text)
    year, month, day = (int(part) for part in parts)
    if not 1 <= month <= 12:
        raise DateError("month out of range: %d" % month)
    if not 1 <= day <= days_in_month(year, month):
        raise DateError("day out of range: %d" % day)
    return (year, month, day)
