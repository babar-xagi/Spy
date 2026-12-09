use python::json as pyjson;
use python::statistics as stats;

use spy_runtime::{py_dict, py_list, SpyPathStep, SpyResult, SpyResultExt};

fn main() -> SpyResult<()> {
    // 1. Construct Python list & compute statistics
    let scores = py_list![10, 20, 30, 40]?;
    let mean: f64 = stats.call("mean", (&scores,))?;
    let stdev: f64 = stats.call("stdev", (&scores,))?;
    println!("mean={mean:.2}, stdev={stdev:.4}");

    // 2. Construct nested Python dictionary using `py_dict!`
    let payload = py_dict! {
        "engine" => "SPY",
        "phase" => 3,
        "scores" => scores,
        "metrics" => py_dict! {
            "mean" => mean,
            "stdev" => stdev,
        }?,
    }?;

    // 3. Fluent indexing & multi-hop navigation
    let third: i64 = payload
        .navigate(&[SpyPathStep::Key("scores"), SpyPathStep::Index(2)])
        .as_i64()?;
    let mean_nested: f64 = payload.at("metrics").at("mean").as_f64()?;
    let tail: Vec<i64> = payload.at("scores").slice(Some(1), None, None)?.to_vec()?;
    println!("scores[2]={third}, nested_mean={mean_nested:.2}, tail={tail:?}");

    // 4. Keyword arguments to Python stdlib
    let pretty: String = pyjson
        .call_kw("dumps", (&payload,), &[("sort_keys", 1i32), ("indent", 2)])?
        .as_string()?;
    println!("{pretty}");

    // 5. Structured Python exception propagation (`KeyError`)
    match payload.at("missing_key") {
        Ok(_) => unreachable!(),
        Err(err) => println!("caught Python exception: {err}"),
    }

    Ok(())
}
