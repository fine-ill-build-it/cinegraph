// SPDX-License-Identifier: MIT
// Copyright (c) 2026 CineGraph contributors

import type { InjectionKey, Ref } from 'vue';
import type { JobEvent } from './api/client';

export const JOB_EVENTS_KEY: InjectionKey<Ref<JobEvent[]>> = Symbol('cinegraph:jobEvents');
export const LAST_COMPLETED_AT_KEY: InjectionKey<Ref<number>> = Symbol('cinegraph:lastCompletedAt');
export const SSE_CONNECTED_KEY: InjectionKey<Ref<boolean>> = Symbol('cinegraph:sseConnected');
export const OPEN_WIZARD_KEY: InjectionKey<() => void> = Symbol('cinegraph:openWizard');
