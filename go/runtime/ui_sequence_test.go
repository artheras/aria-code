package main

import "testing"

func TestUISequenceRequiresSeparateObservationAndReobservesAfterFailure(t *testing.T) {
	const observe = "mcp__desktop__browser_observe"
	const click = "mcp__desktop__browser_click"
	const fill = "mcp__desktop__browser_fill"
	var u uiSequence
	u.nextRound()
	if u.check(click) == "" {
		t.Fatal("click without observation was accepted")
	}
	u.nextRound()
	if u.check(observe) != "" {
		t.Fatal("observe should be allowed")
	}
	u.completed(observe, true)
	if u.check(click) == "" {
		t.Fatal("action planned in the same response as the read was accepted")
	}
	u.nextRound()
	if u.check(click) != "" {
		t.Fatal("first action after observation was blocked")
	}
	u.completed(click, false)
	u.nextRound()
	if u.check(fill) == "" {
		t.Fatal("fill after an unsuccessful action used a stale observation")
	}
	u.nextRound()
	if u.check(observe) != "" {
		t.Fatal("re-observation should be allowed")
	}
	u.completed(observe, false)
	u.nextRound()
	if u.check(fill) == "" {
		t.Fatal("failed observation unlocked action")
	}
}

func TestUISequenceKeepsAdaptersSeparateAndLeavesOrdinaryMCPAlone(t *testing.T) {
	var u uiSequence
	u.nextRound()
	for _, name := range []string{"mcp__finance__financial_backtest", "mcp__second__browser_open", "mcp__first__computer_observe"} {
		if u.check(name) != "" {
			t.Fatal(name)
		}
		u.completed(name, true)
	}
	u.nextRound()
	if u.check("mcp__second__browser_click") == "" || u.check("mcp__first__browser_click") == "" {
		t.Fatal("observation leaked across adapters")
	}
	u.nextRound()
	if u.check("mcp__first__computer_action") != "" {
		t.Fatal("computer observation should unlock computer action")
	}
}
