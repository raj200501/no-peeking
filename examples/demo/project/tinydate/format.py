"""Formatting of calendar dates."""

MONTH_NAMES = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
]


def format_date(date, style="iso"):
    year, month, day = date
    if style == "iso":
        return "%04d-%02d-%02d" % (year, month, day)
    if style == "long":
        return "%d %s %d" % (day, MONTH_NAMES[month - 1], year)
    raise ValueError("unknown style: %r" % style)
