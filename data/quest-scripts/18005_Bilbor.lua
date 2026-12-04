local Ret = 0;
local NPC = 18005;

if (EVENT == 100) then
	QuestNum = SearchQuest(UID, NPC);
	if (QuestNum == 0) then
		SelectMsg(UID, 2, -1, 101, NPC, 10, 193);
	elseif (QuestNum > 1 and  QuestNum < 100) then
		NpcMsg(UID, 101,NPC)
	else
		EVENT = QuestNum
	end
end


if (EVENT == 202) then
SelectMsg(UID, 2, 1207, 43636, NPC, 8142, 203);
end

if (EVENT == 203) then
	MonsterSub = ExistMonsterQuestSub(UID);
	if (MonsterSub == 0) then
		SelectMsg(UID, 4, 1207, 43636, NPC, 22, 204, 23, -1);
	else
		SelectMsg(UID, 2, 1207, 43636, NPC, 10, -1);
	end
end

if (EVENT == 204) then
SaveEvent(UID, 7351)
end

if (EVENT == 207) then
SaveEvent(UID, 7353)
end

if(EVENT == 205) then
	CountA = HowmuchItem(UID, 900605000)
	if( CountA < 1) then
		SelectMsg(UID, 2, 1207, 43636, NPC, 18, 206);
	else
		SelectMsg(UID, 4, 1207, 43636, NPC, 41, 208, 27, -1);
	end
end

if (EVENT == 206) then
	ShowMap(UID, 1237);
end

if (EVENT == 208)then
SLOTKONTROL = CheckGiveSlot(UID, 3)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		 	RunExchange(UID, 6004);
	SaveEvent(UID, 7352)
	end
	end