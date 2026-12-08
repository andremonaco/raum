/**
 * Deployment marks: one small square per environment, coloured by how its
 * newest deployment went. Squares are the pipeline vocabulary — pull requests
 * are numbers. Each mark names its environment and state on hover.
 */

import { Component, For } from "solid-js";

import { bucketDotClass } from "../../lib/githubAttention";
import type { CheckBucket } from "../../lib/githubTypes";
import type { EnvDot } from "../../stores/githubStore";
import { Hint } from "../ui/hint";

const DEPLOY_WORD: Record<CheckBucket, string> = {
  pass: "succeeded",
  fail: "failed",
  pending: "in progress",
  skipped: "inactive",
  cancelled: "cancelled",
};

export const DeployMarks: Component<{ envs: EnvDot[] }> = (props) => (
  <span class="flex shrink-0 items-center gap-0.5">
    <For each={props.envs}>
      {(env) => (
        <Hint
          label={`Deployment to ${env.environment}${env.ref ? ` from ${env.ref}` : ""}: ${DEPLOY_WORD[env.bucket]} \u00b7 ${env.ageLabel}`}
          class="flex h-4 items-center"
        >
          <span class={`size-1.5 rounded-[2px] ${bucketDotClass(env.bucket)}`} />
        </Hint>
      )}
    </For>
  </span>
);
