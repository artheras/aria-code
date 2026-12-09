package main

import (
	"context"
	"encoding/json"
	"math"
	"os"
	"reflect"
	"testing"
)

func TestPriceOptionAgentContract(t *testing.T) {
	if findQuantBinary() == "" {
		t.Skip("aria-quant is not built")
	}
	raw, err := os.ReadFile("../../rust/quant/tests/fixtures/agent-option.json")
	if err != nil {
		t.Fatal(err)
	}
	var cases []struct {
		Name     string
		Input    map[string]any
		Price    *float64
		IsCall   bool `json:"is_call"`
		Sigma    float64
		American bool
		IV       *float64
		IVError  string `json:"iv_error"`
		Error    string
	}
	if err := json.Unmarshal(raw, &cases); err != nil {
		t.Fatal(err)
	}
	ctx := context.Background()
	for _, tc := range cases {
		t.Run(tc.Name, func(t *testing.T) {
			result := priceOptionTool(ctx, tc.Input)
			if tc.Error != "" {
				if result.Success || result.Error != tc.Error {
					t.Fatalf("expected %q, got %#v", tc.Error, result)
				}
				return
			}
			if !result.Success || result.Data["source"] != "aria-quant" {
				t.Fatalf("invalid result: %#v", result)
			}
			spec := result.Data["spec"].(map[string]any)
			if spec["is_call"] != tc.IsCall || spec["sigma"] != tc.Sigma {
				t.Fatalf("invalid normalized spec: %#v", spec)
			}
			greeks, err := runNativeQuantTool(ctx, "price", spec)
			if err != nil || !reflect.DeepEqual(result.Data["greeks"], greeks) {
				t.Fatalf("Greek parity: got %#v, want %#v (%v)", result.Data["greeks"], greeks, err)
			}
			if tc.Price != nil && math.Abs(greeks["price"].(float64)-*tc.Price) > 0.001 {
				t.Fatalf("price=%v, want %v", greeks["price"], *tc.Price)
			}
			if tc.American {
				american, err := runNativeQuantTool(ctx, "american", spec)
				if err != nil || result.Data["american_price"] != american["american_price"] {
					t.Fatalf("American price: got %#v, want %#v (%v)", result.Data["american_price"], american["american_price"], err)
				}
			} else if _, exists := result.Data["american_price"]; exists {
				t.Fatal("unexpected American price")
			}
			if tc.IV != nil {
				iv, ok := result.Data["implied_volatility"].(float64)
				if !ok || math.Abs(iv-*tc.IV) > 0.001 {
					t.Fatalf("implied vol=%v, want %v", iv, *tc.IV)
				}
			}
			if tc.IVError != "" && result.Data["implied_volatility_error"] != tc.IVError {
				t.Fatalf("implied-vol error=%v, want %q", result.Data["implied_volatility_error"], tc.IVError)
			}
		})
	}
}
