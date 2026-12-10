"""Clock implementations."""

import asyncio
import time


class SystemClock:
    """Real wall clock."""

    def now_ns(self) -> int:
        return time.time_ns()

    async def sleep_until_ns(self, deadline_ns: int) -> None:
        delay = (deadline_ns - time.time_ns()) / 1e9
        if delay > 0:
            await asyncio.sleep(delay)


class FakeClock:
    """Clock that jumps forward instantly; records how far it was asked to sleep."""

    def __init__(self, start_ns: int = 1_700_000_000_000_000_000) -> None:
        self._now = start_ns

    def now_ns(self) -> int:
        return self._now

    async def sleep_until_ns(self, deadline_ns: int) -> None:
        self._now = max(self._now, deadline_ns)
        await asyncio.sleep(0)
