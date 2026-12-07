use crate::{
    local_jobs::{local_job_status_response, LocalJobRegistry, LocalJobStatus},
    mcp_utils::mcp_required_job_id,
};

pub(super) fn mcp_local_get_job_status(
    jobs: &LocalJobRegistry,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let job_id = mcp_required_job_id(arguments)?;
    let record = jobs
        .get(&job_id)?
        .ok_or_else(|| format!("job not found: {job_id}"))?;
    let mut status =
        serde_json::to_value(local_job_status_response(&record)).map_err(|error| error.to_string())?;
    // job_read (the listed name, design note job-read-design-note-2026-12-04):
    // a finished job's result rides along when it is kept inline (at most
    // 256 KB), so one tool follows a job to its end. A larger result was
    // written to a file to stay out of responses; job_read does not read it
    // back on every poll (angel review, 2026-12-04) but says how big it is
    // and where to get it. Running and failed jobs have no result.
    if matches!(record.status, LocalJobStatus::Succeeded) {
        if let Some(inline) = record.detail.get("result_inline") {
            status["result"] = inline.clone();
        } else if let Some(bytes) = record.detail.get("result_bytes") {
            status["resultBytes"] = bytes.clone();
            status["resultNote"] = serde_json::json!(
                "The result is larger than 256 KB, so it is not carried here. get_job_result returns it whole."
            );
        }
    }
    Ok(status)
}

pub(super) fn mcp_local_get_job_result(
    jobs: &LocalJobRegistry,
    arguments: &serde_json::Value,
) -> Result<serde_json::Value, String> {
    let job_id = mcp_required_job_id(arguments)?;
    let record = jobs
        .get(&job_id)?
        .ok_or_else(|| format!("job not found: {job_id}"))?;
    if let Some(inline) = record.detail.get("result_inline") {
        return Ok(inline.clone());
    }
    if let Some(value) = jobs.read_spilled_result(&record)? {
        return Ok(value);
    }
    if matches!(record.status, LocalJobStatus::Failed) {
        return Err(record
            .error
            .clone()
            .or_else(|| {
                record
                    .detail
                    .get("error")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| format!("job {job_id} failed")));
    }
    Err(format!("result not available for job {job_id}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    #[test]
    fn mcp_local_get_job_status_and_result_return_finished_payload() {
        let jobs_dir = std::env::temp_dir().join(format!("sophia-mcp-job-{}", Uuid::new_v4()));
        let jobs = LocalJobRegistry::new(jobs_dir.clone()).expect("job registry");
        let record = jobs
            .insert_finished(
                "test",
                Some("graph-a".to_string()),
                1,
                Ok(serde_json::json!({ "ok": true })),
                "application/json",
            )
            .expect("finished job");

        let status = mcp_local_get_job_status(
            &jobs,
            &serde_json::json!({
                "job_id": record.job_id.clone(),
            }),
        )
        .expect("job status");
        assert_eq!(status.get("status"), Some(&serde_json::json!("succeeded")));
        assert_eq!(status["result"], serde_json::json!({ "ok": true }), "job_read carries the result");

        // Larger than the inline limit: not carried on a status poll; its
        // size and where to get it are.
        let big = "x".repeat(crate::runtime_config::LOCAL_JOB_INLINE_RESULT_MAX_BYTES + 1);
        let spilled = jobs
            .insert_finished("test", Some("graph-a".to_string()), 1, Ok(serde_json::json!({ "big": big })), "application/json")
            .expect("spilled job");
        assert!(spilled.detail.get("result_inline").is_none(), "the test needs a spilled result");
        let status = mcp_local_get_job_status(&jobs, &serde_json::json!({ "jobId": spilled.job_id.clone() })).expect("status");
        assert!(status.get("result").is_none(), "a large result stays in its file");
        assert!(status["resultBytes"].as_u64().unwrap() > crate::runtime_config::LOCAL_JOB_INLINE_RESULT_MAX_BYTES as u64);
        assert!(status["resultNote"].as_str().unwrap().contains("get_job_result"));
        let whole = mcp_local_get_job_result(&jobs, &serde_json::json!({ "jobId": spilled.job_id })).expect("result");
        assert_eq!(whole["big"].as_str().map(str::len), Some(big.len()));

        let failed = jobs
            .insert_finished("test", Some("graph-a".to_string()), 1, Err("it broke".to_string()), "application/json")
            .expect("failed job");
        let status = mcp_local_get_job_status(&jobs, &serde_json::json!({ "jobId": failed.job_id })).expect("status");
        assert!(status.get("result").is_none(), "{status}");
        assert_eq!(status["error"], "it broke", "{status}");

        let result = mcp_local_get_job_result(
            &jobs,
            &serde_json::json!({
                "jobId": record.job_id,
            }),
        )
        .expect("job result");
        assert_eq!(result, serde_json::json!({ "ok": true }));

        let _ = fs::remove_dir_all(jobs_dir);
    }
}
