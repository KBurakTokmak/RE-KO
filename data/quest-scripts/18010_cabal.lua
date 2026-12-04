local Ret = 0;
local NPC = 18010;

if (EVENT == 100) then
	QuestNum = SearchQuest(UID, NPC);
	if (QuestNum == 0) then
		SelectMsg(UID, 2, -1, 2, NPC, 10, 2147483003);
	else
		NpcMsg(UID, 2, NPC);
	end
end
