"""Per-run pytest plugin for the existing coverage.py process."""
import json
import os

import coverage
import pytest


@pytest.hookimpl(hookwrapper=True, tryfirst=True)
def pytest_runtest_protocol(item, nextitem):
    cov = coverage.Coverage.current()
    # Respect projects which already choose their own dynamic contexts.
    if cov is None or cov.get_option("run:dynamic_context"):
        yield
        return
    source = os.path.abspath(str(item.fspath))
    line = item.location[1] or 0
    cov.switch_context("openidea:" + json.dumps([item.nodeid, source, line]))
    try:
        yield
    finally:
        cov.switch_context("")
