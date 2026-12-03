"""A stdlib-only approximation of the Praide app host; behavior can differ."""

from .host import MockHost, MockResult

__all__ = ["MockHost", "MockResult"]
