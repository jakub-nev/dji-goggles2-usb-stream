"""Skip, don't queue: decides which encoded frames go to the bridge.

The delay can never build up: a frame the link can't take right away is skipped, and since later
P frames reference it, everything up to the next IDR is skipped too. IDRs are requested from the
encoder at most once per idr_request_interval_s, so a slow link can't cause an IDR storm.
"""


class FlowControl:
    def __init__(self, idr_request_interval_s: float = 1.0):
        self.interval = idr_request_interval_s
        self.waiting = True              # for an IDR
        self.last_request = None

    def _may_request(self, now: float) -> bool:
        if self.last_request is not None and now - self.last_request < self.interval:
            return False
        self.last_request = now
        return True

    def reset(self, now: float) -> bool:
        """New session or a keyframe request: wait for an IDR. True = ask the encoder for one now."""
        self.waiting = True
        return self._may_request(now)

    def decide(self, ready: bool, is_idr: bool, can_send: bool, now: float) -> tuple[bool, bool]:
        """(send this frame, ask the encoder for an IDR)."""
        if not ready:
            return False, False
        if self.waiting and not is_idr:
            return False, self._may_request(now)
        if not can_send:
            self.waiting = True
            return False, self._may_request(now)
        if is_idr:
            self.waiting = False
        return True, False
