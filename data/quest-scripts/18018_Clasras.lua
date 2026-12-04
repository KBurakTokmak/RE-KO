local Ret = 0;
local NPC = 18018;

if (EVENT == 240) then
	QuestNum = SearchQuest(UID, NPC);
	if (QuestNum == 0) then
		SelectMsg(UID, 2, -1, 4853, NPC, 10, 2147483003);
	else
		NpcMsg(UID, 4854, NPC);
	end
end

-- El Morad players, quests 537-540 (delivery NPC)
if (EVENT == 290) then
	SelectMsg(UID, 2, 537, 4855, NPC, 10, 2147483003);
end

if (EVENT == 300) then
	if (GetQuestStatus(UID, 537) == 1 and HowmuchItem(UID, 910166000) > 0) then
		RobItem(UID, 910166000, 1);
		GiveItem(UID, 910167000, 1);
		SaveEvent(UID, 9794);
		SelectMsg(UID, 2, 537, 4856, NPC, 10, 2147483003);
	else
		SelectMsg(UID, 2, 537, 4855, NPC, 10, 2147483003);
	end
end

if (EVENT == 302) then
	SelectMsg(UID, 2, 537, 4857, NPC, 10, 2147483003);
end

if (EVENT == 510) then
	SelectMsg(UID, 2, 539, 4897, NPC, 10, 2147483003);
end

if (EVENT == 511) then
	if (CheckQuestExchange(UID, 2122)) then
		SelectMsg(UID, 4, 539, 4885, NPC, 4006, 3539, 23, 2147483003);
	else
		SelectMsg(UID, 2, 539, 4886, NPC, 10, 2147483003);
	end
end

if (EVENT == 3539) then
	local status = GetQuestStatus(UID, 539);
	if ((status == 1 or status == 3) and CheckQuestExchange(UID, 2122)) then
		RunQuestExchange(UID, 2122);
		SaveEvent(UID, 9801);
	end
end

if (EVENT == 600) then
	local status = GetQuestStatus(UID, 540);
	if (status == 1) then
		if (CheckGiveSlot(UID, 1) == false) then
			SelectMsg(UID, 2, -1, 4894, NPC, 10, 2147483003);
		else
			if (HowmuchItem(UID, 910169000) == 0) then GiveItem(UID, 910169000, 1); end
			SaveEvent(UID, 9806);
			SelectMsg(UID, 2, 540, 4896, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 540, 4897, NPC, 10, 2147483003);
	end
end

if (EVENT == 602) then
	SelectMsg(UID, 2, 540, 4896, NPC, 10, 2147483003);
end

-- Karus players, quests 541-544 (giver NPC)
if (EVENT == 255) then
	SelectMsg(UID, 4, 541, 4858, NPC, 22, 2541, 23, 2147483003);
end

if (EVENT == 2541) then
	local status = GetQuestStatus(UID, 541);
	if (status == 0 or status == 4) then
		if (CheckGiveSlot(UID, 1) == false) then
			SelectMsg(UID, 2, -1, 4894, NPC, 10, 2147483003);
		else
			SaveEvent(UID, 9824);
			if (HowmuchItem(UID, 910170000) == 0) then GiveItem(UID, 910170000, 1); end
		end
	end
end

if (EVENT == 280) then
	local status = GetQuestStatus(UID, 541);
	if (status == 3 and HowmuchItem(UID, 910171000) > 0) then
		SelectMsg(UID, 4, 541, 4861, NPC, 4006, 3541, 23, 2147483003);
	else
		SelectMsg(UID, 2, 541, 4860, NPC, 10, 2147483003);
	end
end

if (EVENT == 3541) then
	if (GetQuestStatus(UID, 541) == 3 and CheckQuestExchange(UID, 2124)) then
		RunQuestExchange(UID, 2124);
		SaveEvent(UID, 9825);
	end
end

if (EVENT == 400) then
	if (GetQuestStatus(UID, 541) == 2) then
		SelectMsg(UID, 2, 542, 4871, NPC, 10, 1542);
	else
		SelectMsg(UID, 2, -1, 4854, NPC, 10, 2147483003);
	end
end

if (EVENT == 1542) then
	SelectMsg(UID, 2, 542, 4872, NPC, 10, 2042);
end

if (EVENT == 2042) then
	SelectMsg(UID, 4, 542, 4873, NPC, 22, 2542, 23, 2147483003);
end

if (EVENT == 2542) then
	local status = GetQuestStatus(UID, 542);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 541) == 2) then
		SaveEvent(UID, 9828);
	end
end

if (EVENT == 405) then
	if (CheckQuestExchange(UID, 2125)) then
		SelectMsg(UID, 4, 542, 4875, NPC, 4006, 3542, 23, 2147483003);
	else
		SelectMsg(UID, 2, 542, 4876, NPC, 10, 2147483003);
	end
end

if (EVENT == 3542) then
	local status = GetQuestStatus(UID, 542);
	if ((status == 1 or status == 3) and CheckQuestExchange(UID, 2125)) then
		RunQuestExchange(UID, 2125);
		SaveEvent(UID, 9829);
	end
end

if (EVENT == 500) then
	local status = GetQuestStatus(UID, 543);
	if (status == 0 or status == 4) then
		if (GetQuestStatus(UID, 542) == 2) then
			SelectMsg(UID, 2, 543, 4881, NPC, 10, 1543);
		else
			SelectMsg(UID, 2, -1, 4854, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 543, 4883, NPC, 10, 2147483003);
	end
end

if (EVENT == 1543) then
	SelectMsg(UID, 4, 543, 4882, NPC, 22, 2543, 23, 2147483003);
end

if (EVENT == 2543) then
	local status = GetQuestStatus(UID, 543);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 542) == 2) then
		SaveEvent(UID, 9832);
	end
end

if (EVENT == 502) then
	SelectMsg(UID, 2, 543, 4883, NPC, 10, 2147483003);
end

if (EVENT == 610) then
	local status = GetQuestStatus(UID, 544);
	if (status == 0 or status == 4) then
		if (GetQuestStatus(UID, 543) == 2) then
			SelectMsg(UID, 2, 544, 4888, NPC, 10, 1544);
		else
			SelectMsg(UID, 2, -1, 4854, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 544, 4896, NPC, 10, 2147483003);
	end
end

if (EVENT == 1544) then
	SelectMsg(UID, 4, 544, 4889, NPC, 22, 2544, 23, 2147483003);
end

if (EVENT == 2544) then
	local status = GetQuestStatus(UID, 544);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 543) == 2) then
		SaveEvent(UID, 9836);
	end
end

if (EVENT == 611) then
	if (GetQuestStatus(UID, 544) == 3 and CheckQuestExchange(UID, 2127)) then
		SelectMsg(UID, 4, 544, 4893, NPC, 4006, 3544, 23, 2147483003);
	else
		SelectMsg(UID, 2, 544, 4896, NPC, 10, 2147483003);
	end
end

if (EVENT == 3544) then
	if (GetQuestStatus(UID, 544) == 3 and CheckQuestExchange(UID, 2127)) then
		RunQuestExchange(UID, 2127);
		SaveEvent(UID, 9837);
	end
end
