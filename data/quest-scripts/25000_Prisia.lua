local Ret = 0;
local NPC = 25000;

if (EVENT == 100) then
	QuestNum = SearchQuest(UID, NPC);
	if (QuestNum == 0) then
		SelectMsg(UID, 2, -1, 6718, NPC, 10, 2147483003);
	else
		NpcMsg(UID, 6721, NPC);
	end
end
