export declare const PROTOCOL = 1;
export declare const PROTOCOL_MIN = 1;
export declare const MAX_FRAME: number;
export type Role = "observer" | "operator";
export type Profile = "read_only" | "interactive" | "supervised" | "autonomous";
export type Priority = "critical" | "high" | "normal" | "low" | "background";
export type MemoryScope = "shared" | "workspace" | "session";
export interface Hello {
    protocol: number;
    server_id: string;
    instance_id: string;
    version: string;
    role: Role;
    capabilities: Array<string>;
    hostname: string;
    os: string;
    arch: string;
    user: string;
    pid: number;
    started_at: string;
    client_id: string;
}
export interface Event {
    seq: number;
    at: string;
    kind: string;
    session: string;
    task?: string | null;
    payload: unknown;
    v: number;
}
export interface Filter {
    session?: string;
    task?: string;
    kinds?: Array<string>;
    exclude?: Array<string>;
}
export interface RpcError {
    code: number;
    message: string;
    data?: unknown;
}
export interface SessionSummary {
    id: string;
    name: string;
    workspace: string;
    state: string;
    model: string | null;
    permission: Profile;
    controller: string | null;
    controlled_by_me?: boolean | null;
    last_task_state?: string | null;
    recovery?: string | null;
    recovery_reason?: string | null;
    updated_at: string;
    effort?: string | null;
    effort_default?: string | null;
    accept_edits?: boolean | null;
    planning?: boolean | null;
    auto_approve?: unknown | null;
}
export interface FileChange {
    path: string;
    state: string;
    changed_since: boolean;
    diff: string;
    relative?: string | null;
    file_id?: number | null;
    last?: number | null;
    can_undo?: boolean | null;
}
export interface Compaction {
    compacted: boolean;
    before: number | null;
    after: number | null;
}
export interface TaskSummary {
    id: string;
    session: string;
    state: string;
    prompt: string;
    result: string;
    result_truncated?: boolean | null;
    empty_answer?: boolean | null;
    attempt?: number | null;
    error: string;
}
export interface TaskResultPage {
    text: string;
    total: number;
}
export interface CreateSession {
    require_model?: boolean;
    request_id?: string | null;
    name?: string | null;
    description?: string;
    labels?: Array<string>;
    profile?: string;
    cwd?: string;
    workspace?: string;
    worktree?: string;
    kind?: string;
    incident?: string | null;
    model?: string | null;
    effort?: string | null;
    temperature?: number | null;
    max_output_tokens?: number | null;
    instructions?: string | null;
    permission?: Profile | null;
    planning?: boolean | null;
    priority?: Priority | null;
    memory?: MemoryScope | null;
    tools?: Array<string> | null;
    deny_tools?: Array<string> | null;
    token_budget?: number | null;
    notify?: boolean | null;
}
export interface SentImage {
    name?: string;
    data?: string;
}
export interface Submit {
    request_id?: string | null;
    session?: string;
    prompt?: string;
    title?: string;
    background?: boolean;
    priority?: Priority | null;
    parent?: string | null;
    depends_on?: Array<string>;
    labels?: Array<string>;
    not_before?: string | null;
    deadline?: string | null;
    timeout_secs?: number | null;
    max_attempts?: number | null;
    notify?: boolean | null;
    model?: string | null;
    effort?: string | null;
    max_steps?: number | null;
    join?: boolean;
    images?: Array<SentImage>;
    typed?: string | null;
}
export declare const messages: {
    readonly en: {
        readonly TRUNCATED: "The daemon shortened the answer. Update and restart the daemon, then retrieve the task by ID.";
        readonly UNAVAILABLE: "The bridge could not start. Check the executable and connection mode.";
        readonly VERSION: "Incompatible HEALIX protocol or missing capability. Update the older program.";
        readonly IDENTITY: "The server identity changed.";
        readonly LOST: "The connection ended. Check the task before sending another request.";
        readonly FRAME: "Invalid or oversized protocol message.";
        readonly DENIED: "This operation is unavailable for this session.";
        readonly RPC: "The server rejected the request.";
        readonly CLOSED: "This client is closed.";
        readonly OVERFLOW: "The event queue is full. Resume from the last event number.";
    };
    readonly ko: {
        readonly TRUNCATED: "데몬이 답변을 줄였습니다. 데몬을 업데이트하고 재시작한 뒤 작업 ID로 다시 조회하세요.";
        readonly UNAVAILABLE: "브리지를 시작하지 못했습니다. 실행 파일과 연결 방식을 확인하세요.";
        readonly VERSION: "HEALIX 규격이 맞지 않거나 필요한 기능이 없습니다. 이전 버전인 프로그램을 업데이트하세요.";
        readonly IDENTITY: "서버 식별자가 변경됐습니다.";
        readonly LOST: "연결이 끊겼습니다. 다시 요청하기 전에 작업 상태를 확인하세요.";
        readonly FRAME: "규격에 맞지 않거나 너무 큰 메시지입니다.";
        readonly DENIED: "이 세션에서는 해당 작업을 할 수 없습니다.";
        readonly RPC: "서버가 요청을 거절했습니다.";
        readonly CLOSED: "종료된 클라이언트입니다.";
        readonly OVERFLOW: "이벤트 대기열이 가득 찼습니다. 마지막 이벤트 번호부터 다시 받으세요.";
    };
};
