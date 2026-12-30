"""Command line entry point."""

import sys

from tinydate import format_date, parse_date


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    for text in argv:
        print(format_date(parse_date(text), style="long"))
    return 0


if __name__ == "__main__":
    sys.exit(main())
