/**
 * Cancel a job through keeper's Core API (`jobs.cancel`, C5-REQ-05): shared by the Jobs place on
 * the river map and Settings › Jobs. Returns `null` when accepted or queued locally; a sentence to
 * display when refused or failed.
 */
import { coreClient, isCoreError } from "@/lib/core";
import { syncErrorMessage } from "@/lib/stores/sync";

export async function cancelJob(jobId: string): Promise<string | null> {
  try {
    const answer = await coreClient().call("jobs.cancel", { job_id: jobId });
    if (answer.outcome === "refused") {
      return answer.sentence || "Could not cancel this job.";
    }
    return null;
  } catch (raw: unknown) {
    if (isCoreError(raw) && raw.message) {
      return raw.message;
    }
    return syncErrorMessage(raw, "Could not cancel this job.");
  }
}
