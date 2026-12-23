export function runStartOptions({durationSeconds,reviewMode,maxPartners,autoDeliver,model,reasoning_effort}) {
  return {durationSeconds,reviewMode,maxPartners,autoDeliver,model,reasoning_effort};
}

export async function recordStartedRun({store,deliveries,projectId,run,options,conversationIds=[],status}) {
  if (deliveries) await deliveries.registerRun(projectId,run,options);
  for (const conversationId of conversationIds.filter(Boolean)) {
    await store.updateConversation(conversationId,row=>{
      row.researchRunId=run.id??null;
      if (options!==undefined) row.researchStartOptions=options;
      row.status=status??(run.state||'running');
    });
  }
}
