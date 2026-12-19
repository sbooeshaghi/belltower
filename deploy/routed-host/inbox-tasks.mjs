import {audience,protectedStore,seal,unseal} from './inbox-crypto.mjs';
import {connectAgent} from './inbox-agent.mjs';

const sourceKey = (room,operation) => 'source/'+room+'/'+operation;

// Only a local composer action can start work. In particular, opening a
// conversation or decrypting another person's message can only read state.
export function chatAgents({device,connection,rooms,hosts,check,api,queue,flush,draw,completed}) {
  const subject = device.subject;
  const local = protectedStore(device);
  const prefix = 'opensci.agent.'+subject+'.'+device.id+'.';
  const entries = new Map(), clients = new Map();
  const lifetime = new AbortController();
  const lock = (room,action) => navigator.locks.request(prefix+room,action);
  const roomFor = room => rooms().find(r => r.id === room && r.state === 'ready');
  const hostFor = pin => hosts().find(h=>h.pin===pin);
  const current = entry => entries.get(entry.room) === entry && !lifetime.signal.aborted;
  function client(pin) {
    check();
    if (!clients.has(pin)) {
      clients.set(pin,connectAgent({pin,subject,connection,signal:lifetime.signal})
        .catch(error => { clients.delete(pin); throw error; }));
    }
    return clients.get(pin);
  }
  function checkVersion(entry) {
    check();
    if (!entry || !current(entry) || entry.raw !== localStorage.getItem(prefix+entry.room))
      throw new Error('The agent changed on another tab. Reopen the chat.');
  }
  function validate(entry) {
    checkVersion(entry);
    const room = roomFor(entry.room);
    if (!room || !entry.data || audience(room) !== entry.data.audience)
      throw new Error('The people in this chat changed. Review them before adding an agent.');
    return room;
  }
  function install(room,data,raw) {
    entries.get(room)?.watch?.abort();
    const entry = {room,data,raw};
    entries.set(room,entry);
    return entry;
  }
  async function persist(entry,data) {
    const room = entry.room;
    const item = {author:subject,room,operation:crypto.randomUUID()};
    const raw = JSON.stringify({...item,envelope:await seal(device,[device],{...item,text:JSON.stringify(data)})});
    validate(entry);
    localStorage.setItem(prefix+room,raw);
    Object.assign(entry,{data,raw,revision:item.operation});
  }
  async function restore(room) {
    check();
    const raw = localStorage.getItem(prefix+room);
    if (raw == null || !roomFor(room)) {
      entries.get(room)?.watch?.abort();
      entries.delete(room);
      return;
    }
    if (entries.get(room)?.raw === raw) return;
    let data;
    try {
      const item = JSON.parse(raw);
      data = JSON.parse(await unseal(device,item.envelope,{...item,room,author:subject}));
      if (!data?.pin || !data.audience) data = null;
    } catch {
      // A damaged device-local host link must never block the human timeline.
      data = null;
    }
    check();
    if (localStorage.getItem(prefix+room)!==raw || !roomFor(room) || entries.get(room)?.raw===raw) return;
    const entry = install(room,data,raw);
    if (data) entry.revision=JSON.parse(raw).operation;
    if (data?.pending && audience(roomFor(room)) === data.audience) {
      // Recovery never issues the POST. A lost receipt requires a deliberate
      // retry of the original request, with its original UUID and timestamp.
      if (data.id) void follow(entry);
      if (!data.accepted) entry.uncertain = true;
    }
  }
  const retry = (entry,error) => {
    if (!current(entry)) return;
    if ([401,403].includes(error.status)) clients.delete(entry.data.pin);
    entry.error = error.message || 'Could not reach the agent.';
    entry.uncertain = !entry.data.accepted;
    draw();
  };
  async function deliver(entry,update) {
    const {room,data} = entry;
    validate(entry);
    const {response,operation} = data.pending;
    // The encrypted outbox and receipt cover reloads, multiple tabs and a
    // lost acknowledgement. Publish only the answer for this request.
    const source={pin:data.pin,space:data.space,id:data.id,branch:data.branch,event:update.answer?.id};
    if ((await api('receipt',{room,operation:response})).seq == null) {
      const adapter = await client(data.pin);
      if (!queue.contains(response)) {
        const stopped = update.terminal === 'cancelled';
        const fallback = stopped ? 'The agent was stopped.' :
          'The agent stopped without an answer. Check the task on the host.';
        let text = update.answer?.text || fallback;
        const large = new TextEncoder().encode(text).length > 32768;
        if (large) text = 'The answer is too long for this chat. Open the task on the host to read it.';
        const outcome = large ? 'on_host' : stopped ? 'stopped' :
          update.reason === 'MaxTokens' ? 'truncated' : undefined;
        // Keep host identifiers on the requesting device only.
        await local.write(sourceKey(room,response),source);
        await queue.queue(validate(entry),text,response,{agent:true,replyTo:operation,
          model:update.answer?.model,outcome,failed:!update.answer && !stopped});
      }
      await queue.flush(rooms(),response,async () => {
        validate(entry);
        await adapter.verifyPrivate(data,source.event);
        validate(entry);
      });
      if (queue.contains(response)) throw new Error('Reopen the chat to check answer delivery.');
    } else if (queue.contains(response)) await queue.cancel(response);
    const {pending,accepted,...link} = data;
    await persist(entry,{...link,cursor:update.cursor});
    if (entry.live === operation && update.answer && update.reason !== 'MaxTokens') completed?.(room,response);
    entry.live=null;
    entry.update=null;
    entry.error=null;
    entry.uncertain=false;
    draw();
    void flush();
  }
  async function follow(entry) {
    entry.watch?.abort();
    const ctl = entry.watch = new AbortController();
    try {
      validate(entry);
      const adapter = await client(entry.data.pin);
      if (ctl.signal.aborted) return;
      validate(entry);
      entry.error=null;
      const {pending,...link} = entry.data;
      await adapter.watch({...link,operation:pending.operation,signal:ctl.signal,onUpdate(update) {
        if (!current(entry) || ctl.signal.aborted || entry.data.pending !== pending) return;
        entry.update=update;
        if (update.turn || update.terminal || update.ask || update.approvals.length) entry.uncertain=false;
        if (update.terminal) {
          void lock(entry.room,() => deliver(entry,update)).catch(error => retry(entry,error));
        } else draw();
      }});
      // live.watch returns on failed authorization, retries transient drops
      // itself and stops on a terminal event. Reconnect must open fresh TLS.
      if (!ctl.signal.aborted && !entry.update?.terminal) {
        clients.delete(entry.data.pin);
        retry(entry,new Error('Host access expired. Reconnect to check the task.'));
      }
    } catch (error) { if (!ctl.signal.aborted) retry(entry,error); }
  }
  async function dispatch(entry) {
    const {room} = entry;
    try {
      validate(entry);
      const {operation,text} = entry.data.pending;
      // The sealed intent survives a crash before local queue admission. Only
      // an explicit retry may repair this gap and start work.
      if (!queue.contains(operation) && (await api('receipt',{room,operation})).seq == null) {
        await lock(room,async () => {
          const target=validate(entry);
          if (entry.data.pending?.operation !== operation || entry.data.accepted || queue.contains(operation)) return;
          await queue.queue(target,text,operation,{request:entry.data.host});
        });
      }
      await queue.flush(rooms(),operation);
      if ((await api('receipt',{room,operation})).seq == null) throw new Error('Confirm message delivery before asking the agent.');
      const adapter = await client(entry.data.pin);
      await lock(room,async () => {
        validate(entry);
        const data=entry.data;
        if (!data.pending || data.pending.operation!==operation || data.accepted) return;
        entry.watch?.abort();
        entry.error=null;
        entry.uncertain=false;
        const task={...data,...data.pending};
        try {
          if (data.id) await adapter.send(task);
          else await adapter.create({...task,onCreated:link=>persist(entry,{...data,...link})});
        } catch (error) {
          // A revision conflict is a definite refusal, not a lost receipt.
          if (error.code!=='settings_changed') throw error;
          const {pending,accepted,...link}=entry.data;
          await persist(entry,{...link,needsModel:true});
          entry.live=null;
          entry.update=null;
          entry.error=null;
          draw();
          return;
        }
        await persist(entry,{...entry.data,accepted:true});
      });
      if (entry.data.pending) void follow(entry);
    } catch (error) {
      retry(entry,error);
      if (entry.data.id && current(entry) && entry.data.pending) void follow(entry);
    }
  }
  function control(entry,method,args) {
    return async () => {
      try {
        await lock(entry.room,async () => {
          validate(entry);
          const adapter=await client(entry.data.pin);
          validate(entry);
          await adapter[method]({...entry.data,...args});
        });
        return true;
      } catch (error) { retry(entry,error); return false; }
    };
  }
  async function detach(entry,expected,revision,{cancel=false}={}) {
    if (!entry) throw new Error('Reopen this chat before changing the agent.');
    const {room,data} = entry;
    await lock(room,async () => {
      checkVersion(entry);
      if (entry.revision !== revision || entry.data !== data || data?.pending?.operation !== expected)
        throw new Error('The task changed. Check the current agent before removing it.');
      if (data?.pending) await queue.cancel(data.pending.response);
      if (cancel) await queue.cancel(expected);
      const target = roomFor(room);
      if (target && data && audience(target)===data.audience) {
        await queue.queue(target,'Removed agent on '+data.host,undefined,{presence:'left',host:data.host});
      }
      entry.watch?.abort();
      localStorage.removeItem(prefix+room);
      entries.delete(room);
    });
    draw();
    void flush();
    return true;
  }
  function state(room) {
    const entry=entries.get(room);
    if (!entry || !roomFor(room)) return null;
    const {data,update,error,uncertain}=entry;
    if (!data || data.audience!==audience(roomFor(room))) {
      return {unavailable:true,revision:entry.revision,pending:data?.pending,status:data ?
        'Participants changed. Remove the agent before sharing more.' : 'Agent link unavailable on this device. Remove it from the participant list to start again.'};
    }
    const actions=[];
    const online=!!hostFor(data.pin)?.online;
    if (data.pending && (error || uncertain)) {
      if (uncertain) actions.push({label:'Retry same request',run:() => dispatch(entry)});
      if (data.id) actions.push({label:'Reconnect',run:() => follow(entry)});
    }
    const reconnecting = update?.status === 'Reconnecting…';
    return {...data,revision:entry.revision,busy:!!data.pending,canStop:!!update?.turn && !update.terminal,online,actions,ask:update?.ask,approvals:update?.approvals,
      status:error || (data.needsModel ? 'Host settings changed. Choose the model and ask again.' : uncertain ? 'Confirmation unavailable. Check the host before retrying.' :
        reconnecting ? update.status : update?.activity || (data.pending ? 'Waiting for agent…' : ''))};
  }
  return {
    restore,state,
    async source(room,message) {
      if (!message.agent || message.device !== device.id || message.author !== subject) return null;
      try { return await local.read(sourceKey(room,message.operation)); }
      catch { return null; }
    },
    async changed(key,selected) {
      if (!key?.startsWith(prefix)) return;
      const room=key.slice(prefix.length);
      if (room===selected || entries.has(room)) { await restore(room); draw(); }
    },
    async cancel(room,operation) {
      await restore(room);
      const entry=entries.get(room);
      if (entry?.data?.pending?.operation===operation) return detach(entry,operation,entry.revision,{cancel:true});
      await queue.cancel(operation);
    },
    async browser(room,id,signal,denied) {
      const task = entries.get(room)?.data;
      function verify() {
        const entry = entries.get(room);
        validate(entry);
        // Another tab can replace the encrypted record for the same task.
        if (entry.data.id !== id || entry.data.pin !== task?.pin || entry.data.space !== task.space ||
            entry.data.branch !== task.branch || !hostFor(task.pin)?.online) throw new Error('The task is unavailable.');
      }
      verify();
      const connection = client(task.pin);
      const host = await connection;
      signal.throwIfAborted();
      verify();
      return host.browser(task,verify,signal,error => {
        if (signal.aborted) return;
        if (clients.get(task.pin) === connection) clients.delete(task.pin);
        denied(error);
      });
    },
    async providerKeys(pin) {
      if (!hostFor(pin)?.online) throw new Error('Choose an online host.');
      return (await client(pin)).providerKeys();
    },
    credentialsChanged() {
      for (const host of clients.values()) void host.then(h => h.credentialsChanged(),() => {});
    },
    async options(pin,...args) { return (await client(pin)).options(...args); },
    remove(room,expected,revision) { return detach(entries.get(room),expected,revision); },
    async hostRevision(room,revision) {
      const entry=entries.get(room);
      validate(entry);
      if (entry.revision!==revision) throw new Error('Reopen the model picker.');
      const host=await client(entry.data.pin);
      validate(entry);
      return host.revision(entry.data);
    },
    async configure(room,{revision,audience:people,expectedRevision,...config}) {
      await lock(room,async () => {
        const target=roomFor(room), previous=entries.get(room);
        if (!target || previous?.data?.pending) throw new Error('Finish the current task before changing the agent.');
        if ((previous?.revision ?? null) !== (revision ?? null) || people !== audience(target))
          throw new Error('The chat changed. Review the people and agent before saving.');
        const key=prefix+room;
        if ((previous?.raw ?? null)!==localStorage.getItem(key)) throw new Error('Reopen this chat before changing the agent.');
        if (previous?.data) {
          const {data} = previous;
          validate(previous);
          if (config.pin !== data.pin) throw new Error('Reopen this chat before changing hosts.');
          if (config.space === data.space && config.project === data.project) {
            if (data.id && config.model && expectedRevision!=null) {
              const host = await client(data.pin);
              validate(previous);
              config.settingsRevision=await host.configure({...data,settingsRevision:expectedRevision},config.model);
            }
            config.needsModel=false;
            await persist(previous,{...data,...config});
            previous.error=null;
          } else {
            // A different folder starts a new private execution context.
            await persist(previous,{...config,host:data.host,audience:data.audience});
          }
          return;
        }
        const h=hostFor(config.pin);
        if (!h?.online) throw new Error('Choose an online host.');
        const data={...config,host:h.name,audience:audience(target)};
        const entry=install(room,data,previous?.raw ?? null);
        try {
          await persist(entry,data);
          await queue.queue(target,'Added agent on '+h.name,undefined,{presence:'joined',host:h.name});
        } catch (error) {
          if (previous) { entries.set(room,previous); localStorage.setItem(key,previous.raw); }
          else { entries.delete(room); localStorage.removeItem(key); }
          throw error;
        }
      });
      void flush();
    },
    async request(room,text,{prompt,quotes,revision,audience:people}) {
      const entry=entries.get(room);
      if (!entry?.data || !hostFor(entry.data.pin)?.online) throw new Error('Reconnect your agent host.');
      await lock(room,async () => {
        const target=validate(entry);
        if (entry.revision !== revision || people !== audience(target))
          throw new Error('The destination changed. Review the folder and model before sending.');
        const before=entry.data;
        if (before.needsModel) throw new Error('Choose the model again before sending.');
        if (before.pending) throw new Error('Wait for this agent to finish.');
        const pending={text,operation:crypto.randomUUID(),createdAt:Date.now(),response:crypto.randomUUID(),
          prompt:[prompt,quotes].filter(Boolean).join('\n\n')};
        await persist(entry,{...before,pending});
        entry.live=pending.operation;
        try { await queue.queue(target,text,pending.operation,{request:before.host}); }
        catch (error) { await persist(entry,before); throw error; }
      });
      void dispatch(entry);
    },
    stop(room) {
      const entry=entries.get(room);
      return control(entry,'stop',{turn:entry.update?.turn})();
    },
    approve(room,approval,approved) {
      const entry=entries.get(room);
      if (!entry?.update?.approvals.includes(approval)) return false;
      return control(entry,'approve',{approval,approved})();
    },
    answer(room,ask,response) {
      const entry=entries.get(room);
      if (ask !== entry?.update?.ask) return false;
      return control(entry,'answer',{ask,response})();
    },
    close() {
      lifetime.abort();
      for (const entry of entries.values()) entry.watch?.abort();
      entries.clear();
    }
  };
}
