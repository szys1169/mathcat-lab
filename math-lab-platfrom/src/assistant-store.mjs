import {randomUUID} from 'node:crypto';
import fs from 'node:fs/promises';
import path from 'node:path';
import {QueuedJsonWriter} from './fs-utils.mjs';

export function assistantError(code, message, status = 409) {
  return Object.assign(new Error(message), {code, status});
}

function scopedSession(state, id, scopeId) {
  const session = state.sessions.find(row => row.id === id);
  if (!session) throw assistantError('ASSISTANT_SESSION_MISSING', '科研助手会话不存在。', 404);
  if (scopeId !== session.scopeId) {
    throw assistantError('ASSISTANT_SCOPE_CHANGED', '工作区或项目已切换，请刷新科研助手。');
  }
  return session;
}

function publicSession(session) {
  const {id, workspaceId, projectId, scopeId, createdAt, updatedAt} = session;
  return structuredClone({id, workspaceId, projectId, scopeId, createdAt, updatedAt,
    turns:session.turns.filter(turn => turn.projectId === projectId),
    pendingConfirmations:session.pendingConfirmations.filter(row => row.projectId === projectId),
    drafts:session.drafts.filter(draft => draft.projectId === projectId)});
}

function expirePending(session, now, reason) {
  for (const confirmation of session.pendingConfirmations) {
    if (confirmation.state === 'pending') {
      confirmation.state = 'expired';
      confirmation.expiredReason = reason;
      confirmation.resolvedAt = now;
    }
  }
}

export class AssistantStore {
  constructor(runtimeRoot, {now = Date.now} = {}) {
    this.file = path.join(runtimeRoot, 'assistant-sessions.json');
    this.writer = new QueuedJsonWriter(this.file);
    this.now = now;
    this.state = {schemaVersion:1,sessions:[]};
    this.pending = Promise.resolve();
  }

  async load() {
    try {
      this.state = JSON.parse(await fs.readFile(this.file, 'utf8'));
    } catch (error) {
      if (error.code === 'ENOENT') return this;
      throw error;
    }
    if (this.state.schemaVersion !== 1 || !Array.isArray(this.state.sessions)) {
      throw assistantError('ASSISTANT_STORE_INVALID', '科研助手会话文件格式无效。', 500);
    }
    if (this.state.sessions.length) {
      await this.transact(state => {
        for (const session of state.sessions) {
          session.scopeId = randomUUID();
          expirePending(session, this.timestamp(), 'session_reloaded');
        }
      });
    }
    return this;
  }

  timestamp() {
    return new Date(this.now()).toISOString();
  }

  transact(change) {
    const operation = this.pending.catch(() => {}).then(async () => {
      const state = structuredClone(this.state);
      const value = await change(state);
      await this.writer.save(state);
      this.state = state;
      return value;
    });
    this.pending = operation;
    return operation;
  }

  bind(workspaceId, projectId = null) {
    return this.transact(state => {
      let session = state.sessions.find(row => row.workspaceId === workspaceId);
      const now = this.timestamp();
      if (!session) {
        session = {id:randomUUID(), workspaceId, projectId, scopeId:randomUUID(), createdAt:now,
          updatedAt:now, turns:[],pendingConfirmations:[],drafts:[]};
        state.sessions.push(session);
      } else if (session.projectId !== projectId) {
        expirePending(session, now, 'scope_changed');
        session.projectId = projectId;
        session.scopeId = randomUUID();
        session.updatedAt = now;
      }
      return publicSession(session);
    });
  }

  read(id, scopeId) {
    return publicSession(scopedSession(this.state, id, scopeId));
  }

  addTurn(id, scopeId, input, {maxTurns = Infinity} = {}) {
    return this.transact(state => {
      const session = scopedSession(state, id, scopeId);
      if (input.role === 'user' && session.turns.filter(turn=>turn.role==='user').length >= maxTurns) {
        throw assistantError('ASSISTANT_SESSION_LIMIT','此工作区的助手会话已达到轮次上限。',429);
      }
      const turn = {...input,id:randomUUID(),projectId:session.projectId,createdAt:this.timestamp()};
      session.turns.push(turn);
      session.updatedAt = turn.createdAt;
      return structuredClone(turn);
    });
  }

  requestConfirmation(id, scopeId, input) {
    return this.transact(state => {
      const session = scopedSession(state, id, scopeId);
      if (input.draftId && session.pendingConfirmations.some(card=>card.draftId===input.draftId
        && (card.state==='expired'||card.state==='pending'&&Date.parse(card.expiresAt)<=this.now()))) {
        throw assistantError('ASSISTANT_DRAFT_EXPIRED','确认已过期，请重新起草。');
      }
      const confirmation = {...input,id:randomUUID(),projectId:session.projectId,scopeId,
        state:'pending',createdAt:this.timestamp(),expiresAt:new Date(this.now()+30*60*1000).toISOString()};
      session.pendingConfirmations.push(confirmation);
      session.updatedAt = confirmation.createdAt;
      return structuredClone(confirmation);
    });
  }

  resolveConfirmation(id, scopeId, confirmationId, decision, perform) {
    if (!['confirm','cancel'].includes(decision)) {
      return Promise.reject(assistantError('ASSISTANT_BAD_DECISION','请选择确认或取消。',400));
    }
    return this.transact(async state => {
      const session = scopedSession(state, id, scopeId);
      const item = session.pendingConfirmations.find(row=>row.id===confirmationId && row.projectId===session.projectId);
      if (!item) throw assistantError('ASSISTANT_CONFIRMATION_MISSING', '确认项不存在。', 404);
      if (item.state !== 'pending') return structuredClone(item);
      if (item.scopeId !== scopeId || Date.parse(item.expiresAt) <= this.now()) {
        item.state = 'expired';
        item.expiredReason = 'timeout';
      } else if (decision === 'cancel') {
        item.state = 'cancelled';
      } else {
        try {
          item.result = await perform(structuredClone(item),publicSession(session));
          item.state = 'confirmed';
        } catch(error) {
          if (error.status!==409) throw error;
          item.state = 'expired';
          item.expiredReason = error.code==='ASSISTANT_RUN_ACTIVE' ? 'run_active' : 'version_conflict';
          item.message = error.message;
        }
      }
      item.resolvedAt = this.timestamp();
      session.updatedAt = item.resolvedAt;
      return structuredClone(item);
    });
  }

  saveDraft(id,scopeId,input) {
    return this.transact(state=>{
      const session = scopedSession(state,id,scopeId);
      const draft = {...input,id:randomUUID(),projectId:session.projectId,createdAt:this.timestamp()};
      session.drafts.push(draft);
      session.updatedAt = draft.createdAt;
      return structuredClone(draft);
    });
  }
}
