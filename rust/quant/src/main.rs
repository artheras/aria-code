mod agent_valuation;
mod file_backtest;

use aria_quant::{
    calculate_greeks, calculate_risk_metrics, check_order_compliance, compute_wacc, dcf_valuation,
    implied_volatility, optimize_min_variance, optimize_risk_parity, peer_comps_valuation,
    portfolio_return, portfolio_volatility, price_american_crr, run_backtest, run_engine_backtest,
    simulate_gbm_parallel, validate_point_in_time, validate_research_backtest, BacktestRequest,
    DCFInput, EngineBacktestRequest, MonteCarloConfig, OptionSpec, PeerCompsInput, PitCheckRequest,
    PortfolioAllocation, PortfolioInput, ResearchValidationRequest, RiskMetricsInput, RiskPolicy,
    WACCInput,
};
use std::env;
use std::io::{self, Read};

fn print_usage() {
    eprintln!(
        "Usage: aria-quant <command> [json_payload]\n\
         Commands:\n\
           price-batch   Batch Black-Scholes pricing and Greeks\n\
           price         Calculate Black-Scholes price and all Greeks\n\
           implied-vol   Solve for Black-Scholes implied volatility\n\
           american      Calculate American option price via CRR binomial tree\n\
           monte-carlo   Run parallel multi-threaded Monte Carlo path simulation\n\
           portfolio     Compute Risk Parity & Minimum Variance portfolio weights\n\
           backtest      Run high-speed event-driven strategy backtest\n\
           dcf           Run Discounted Cash Flow (DCF) valuation\n\
           wacc          Compute Weighted Average Cost of Capital (WACC)\n\
           peer-comps    Run Peer Multiples (EV/EBITDA, P/E, EV/Revenue) valuation\n\
           strategy-backtest-file --input FILE   Run a legacy JSON strategy backtest locally\n\
         If json_payload is omitted, payload is read from stdin."
    );
}

fn read_input(args: &[String]) -> Result<String, String> {
    if args.len() > 2 {
        Ok(args[2].clone())
    } else {
        let mut buffer = String::new();
        io::stdin()
            .read_to_string(&mut buffer)
            .map_err(|e| format!("Failed to read stdin: {}", e))?;
        Ok(buffer)
    }
}

fn main() {
    // Keep native path bytes rather than converting file names to Unicode.
    let mut os_args = env::args_os().skip(1);
    if os_args
        .next()
        .is_some_and(|arg| arg == "strategy-backtest-file")
    {
        let args = os_args.collect::<Vec<_>>();
        let code = file_backtest::command(&args, io::stdout().lock(), io::stderr().lock());
        std::process::exit(code);
    }
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        print_usage();
        std::process::exit(1);
    }

    let command = args[1].as_str();
    let raw_json = match read_input(&args) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Error: {}", e);
            std::process::exit(1);
        }
    };

    match command {
        "price-batch" => {
            #[derive(serde::Deserialize)]
            struct Batch {
                specs: Vec<OptionSpec>,
            }
            let batch: Batch = serde_json::from_str(&raw_json).unwrap_or_else(|error| {
                eprintln!("Invalid batch: {error}");
                std::process::exit(1);
            });
            if batch.specs.is_empty()
                || batch.specs.len() > 100_000
                || batch.specs.iter().any(|s| {
                    ![s.s, s.k, s.t, s.r, s.sigma, s.q]
                        .iter()
                        .all(|v| v.is_finite())
                        || s.s <= 0.0
                        || s.k <= 0.0
                        || s.t <= 0.0
                        || s.sigma <= 0.0
                })
            {
                eprintln!("Batch needs 1..100000 finite specs with positive spot, strike, maturity, volatility");
                std::process::exit(1);
            }
            let results: Vec<_> = batch.specs.iter().map(calculate_greeks).collect();
            println!("{}", serde_json::json!({"results": results}));
        }
        "price" => {
            let spec: OptionSpec = match serde_json::from_str(&raw_json) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("Invalid OptionSpec JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let greeks = calculate_greeks(&spec);
            println!("{}", serde_json::to_string_pretty(&greeks).unwrap());
        }
        "implied-vol" => {
            #[derive(serde::Deserialize)]
            struct IvRequest {
                market_price: f64,
                s: f64,
                k: f64,
                t: f64,
                r: f64,
                #[serde(default)]
                q: f64,
                is_call: bool,
            }
            let req: IvRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid IvRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match implied_volatility(
                req.market_price,
                req.s,
                req.k,
                req.t,
                req.r,
                req.q,
                req.is_call,
            ) {
                Ok(iv) => {
                    println!(
                        "{}",
                        serde_json::json!({ "implied_volatility": iv, "success": true })
                    );
                }
                Err(e) => {
                    println!("{}", serde_json::json!({ "error": e, "success": false }));
                    std::process::exit(1);
                }
            }
        }
        "american" => {
            #[derive(serde::Deserialize)]
            struct AmericanRequest {
                #[serde(flatten)]
                spec: OptionSpec,
                #[serde(default = "default_steps")]
                steps: usize,
            }
            fn default_steps() -> usize {
                500
            }

            let req: AmericanRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid AmericanRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let price = price_american_crr(&req.spec, req.steps);
            println!(
                "{}",
                serde_json::json!({ "american_price": price, "steps": req.steps })
            );
        }
        "monte-carlo" => {
            let cfg: MonteCarloConfig = match serde_json::from_str(&raw_json) {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Invalid MonteCarloConfig JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let res = simulate_gbm_parallel(&cfg);
            println!("{}", serde_json::to_string_pretty(&res).unwrap());
        }
        "portfolio" => {
            let inp: PortfolioInput = match serde_json::from_str(&raw_json) {
                Ok(i) => i,
                Err(e) => {
                    eprintln!("Invalid PortfolioInput JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let rf = inp.risk_free_rate.unwrap_or(0.02);
            let rp_weights = optimize_risk_parity(&inp.cov_matrix);
            let rp_ret = portfolio_return(&rp_weights, &inp.returns);
            let rp_vol = portfolio_volatility(&rp_weights, &inp.cov_matrix);
            let rp_sharpe = if rp_vol > 1e-8 {
                (rp_ret - rf) / rp_vol
            } else {
                0.0
            };

            let mv_weights = optimize_min_variance(&inp.cov_matrix);
            let mv_ret = portfolio_return(&mv_weights, &inp.returns);
            let mv_vol = portfolio_volatility(&mv_weights, &inp.cov_matrix);
            let mv_sharpe = if mv_vol > 1e-8 {
                (mv_ret - rf) / mv_vol
            } else {
                0.0
            };

            let result = serde_json::json!({
                "assets": inp.assets,
                "risk_parity": PortfolioAllocation {
                    method: "risk_parity".to_string(),
                    weights: rp_weights,
                    expected_return: rp_ret,
                    expected_volatility: rp_vol,
                    sharpe_ratio: rp_sharpe,
                },
                "minimum_variance": PortfolioAllocation {
                    method: "minimum_variance".to_string(),
                    weights: mv_weights,
                    expected_return: mv_ret,
                    expected_volatility: mv_vol,
                    sharpe_ratio: mv_sharpe,
                }
            });
            println!("{}", serde_json::to_string_pretty(&result).unwrap());
        }
        "backtest" => {
            let req: BacktestRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid BacktestRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let res = run_backtest(&req.bars, &req.config);
            println!("{}", serde_json::to_string_pretty(&res).unwrap());
        }
        "validate-backtest" => {
            let req: ResearchValidationRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid ResearchValidationRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let report = validate_research_backtest(&req);
            println!("{}", serde_json::to_string_pretty(&report).unwrap());
        }
        "check-risk" => {
            #[derive(serde::Deserialize)]
            struct RiskRequest {
                policy: RiskPolicy,
                target_weight: f64,
                #[serde(default = "default_one")]
                gross_leverage: f64,
                #[serde(default)]
                current_drawdown_pct: f64,
                #[serde(default = "default_one")]
                cash_reserve_pct: f64,
                #[serde(default)]
                is_short: bool,
            }
            fn default_one() -> f64 {
                1.0
            }
            let req: RiskRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid RiskRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let out = check_order_compliance(
                &req.policy,
                req.target_weight,
                req.gross_leverage,
                req.current_drawdown_pct,
                req.cash_reserve_pct,
                req.is_short,
            );
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "check-pit" => {
            let req: PitCheckRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid PitCheckRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            let out = validate_point_in_time(&req);
            println!("{}", serde_json::to_string_pretty(&out).unwrap());
        }
        "agent-dcf" | "agent-wacc" | "agent-peer-comps" => {
            match agent_valuation::run(command, &raw_json) {
                Ok(out) => println!("{out}"),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        "dcf" => {
            let req: DCFInput = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid DCFInput JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match dcf_valuation(&req) {
                Ok(out) => println!("{}", serde_json::to_string_pretty(&out).unwrap()),
                Err(e) => {
                    eprintln!("DCF error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "wacc" => {
            let req: WACCInput = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid WACCInput JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match compute_wacc(&req) {
                Ok(out) => println!("{}", serde_json::to_string_pretty(&out).unwrap()),
                Err(e) => {
                    eprintln!("WACC error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "peer-comps" => {
            let req: PeerCompsInput = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid PeerCompsInput JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match peer_comps_valuation(&req) {
                Ok(out) => println!("{}", serde_json::to_string_pretty(&out).unwrap()),
                Err(e) => {
                    eprintln!("Peer comps error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "strategy-backtest" => {
            let req: EngineBacktestRequest = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid EngineBacktestRequest JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match run_engine_backtest(&req) {
                Ok(out) => println!("{}", serde_json::to_string_pretty(&out).unwrap()),
                Err(e) => {
                    eprintln!("Strategy backtest error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        "risk-metrics" => {
            let req: RiskMetricsInput = match serde_json::from_str(&raw_json) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!("Invalid RiskMetricsInput JSON: {}", e);
                    std::process::exit(1);
                }
            };
            match calculate_risk_metrics(&req) {
                Ok(out) => println!("{}", serde_json::to_string_pretty(&out).unwrap()),
                Err(e) => {
                    eprintln!("Risk metrics error: {}", e);
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("Unknown command: {}", command);
            print_usage();
            std::process::exit(1);
        }
    }
}
