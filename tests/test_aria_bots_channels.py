"""Contract tests for services/aria-bots/src/aria_bots/channels."""

from __future__ import annotations

import sys
from pathlib import Path

BOTS_SRC = Path(__file__).resolve().parents[1] / "services" / "aria-bots" / "src"
if str(BOTS_SRC) not in sys.path:
    sys.path.insert(0, str(BOTS_SRC))

from aria_bots.channels.approvals import APPROVERS_ENV, can_decide
from aria_bots.channels.conversation import ADMINS_ENV
from aria_bots.channels.registry import (
    CHANNEL_TASK_SCHEMA,
    channel_map,
    default_channels,
    enabled_channels,
)


def test_channel_registry_default_and_enabled_resolution() -> None:
    assert CHANNEL_TASK_SCHEMA == "aria.channel_task.v1"
    specs = default_channels()
    by_name = channel_map()
    assert len(specs) == len(by_name)
    assert {"tradingview", "webhook_jobs", "telegram", "feishu", "macos_notify", "email"} <= set(by_name)

    assert enabled_channels({}, {}) == []

    enabled = enabled_channels(
        {"macos_notifications": True},
        {"TELEGRAM_BOT_TOKEN": "tok-123", "FEISHU_WEBHOOK_URL": "   "},
    )
    assert [spec.name for spec in enabled] == ["telegram", "macos_notify"]


def test_channel_approvals_can_decide_checks_channel_scoped_ids() -> None:
    assert can_decide("feishu", ("ou_1",), env={}) is False

    env = {
        APPROVERS_ENV: "feishu:ou_approver, telegram:123",
        ADMINS_ENV: "feishu:ou_admin",
    }
    assert can_decide("feishu", ("ou_approver",), env=env) is True
    assert can_decide("feishu", ("ou_admin",), env=env) is True
    assert can_decide("telegram", ("ou_approver",), env=env) is False
    assert can_decide("telegram", ("", "123"), env=env) is True
