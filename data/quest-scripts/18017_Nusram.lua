local Ret = 0;
local NPC = 18017;

if (EVENT == 240) then
	QuestNum = SearchQuest(UID, NPC);
	if (QuestNum == 0) then
		SelectMsg(UID, 2, -1, 4851, NPC, 10, 2147483003);
	else
		NpcMsg(UID, 4852, NPC);
	end
end

-- El Morad players, quests 537-540 (giver NPC)
if (EVENT == 255) then
	SelectMsg(UID, 2, 537, 4846, NPC, 10, 1537);
end

if (EVENT == 1537) then
	SelectMsg(UID, 4, 537, 4847, NPC, 22, 2537, 23, 2147483003);
end

if (EVENT == 2537) then
	local status = GetQuestStatus(UID, 537);
	if (status == 0 or status == 4) then
		if (CheckGiveSlot(UID, 1) == false) then
			SelectMsg(UID, 2, -1, 4894, NPC, 10, 2147483003);
		else
			SaveEvent(UID, 9775);
			if (HowmuchItem(UID, 910166000) == 0) then GiveItem(UID, 910166000, 1); end
		end
	end
end

if (EVENT == 280) then
	local status = GetQuestStatus(UID, 537);
	if (status == 3 and HowmuchItem(UID, 910167000) > 0) then
		SelectMsg(UID, 4, 537, 4850, NPC, 4006, 3537, 23, 2147483003);
	else
		SelectMsg(UID, 2, 537, 4849, NPC, 10, 2147483003);
	end
end

if (EVENT == 3537) then
	if (GetQuestStatus(UID, 537) == 3 and CheckQuestExchange(UID, 2120)) then
		RunQuestExchange(UID, 2120);
		SaveEvent(UID, 9776);
	end
end

if (EVENT == 400) then
	if (GetQuestStatus(UID, 537) == 2) then
		SelectMsg(UID, 2, 538, 4865, NPC, 10, 1538);
	else
		SelectMsg(UID, 2, -1, 4852, NPC, 10, 2147483003);
	end
end

if (EVENT == 1538) then
	SelectMsg(UID, 2, 538, 4866, NPC, 10, 2038);
end

if (EVENT == 2038) then
	SelectMsg(UID, 4, 538, 4867, NPC, 22, 2538, 23, 2147483003);
end

if (EVENT == 2538) then
	local status = GetQuestStatus(UID, 538);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 537) == 2) then
		SaveEvent(UID, 9779);
	end
end

if (EVENT == 405) then
	if (CheckQuestExchange(UID, 2121)) then
		SelectMsg(UID, 4, 538, 4869, NPC, 4006, 3538, 23, 2147483003);
	else
		SelectMsg(UID, 2, 538, 4870, NPC, 10, 2147483003);
	end
end

if (EVENT == 3538) then
	local status = GetQuestStatus(UID, 538);
	if ((status == 1 or status == 3) and CheckQuestExchange(UID, 2121)) then
		RunQuestExchange(UID, 2121);
		SaveEvent(UID, 9780);
	end
end

if (EVENT == 500) then
	local status = GetQuestStatus(UID, 539);
	if (status == 0 or status == 4) then
		if (GetQuestStatus(UID, 538) == 2) then
			SelectMsg(UID, 2, 539, 4877, NPC, 10, 1539);
		else
			SelectMsg(UID, 2, -1, 4852, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 539, 4880, NPC, 10, 2147483003);
	end
end

if (EVENT == 1539) then
	SelectMsg(UID, 4, 539, 4878, NPC, 22, 2539, 23, 2147483003);
end

if (EVENT == 2539) then
	local status = GetQuestStatus(UID, 539);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 538) == 2) then
		SaveEvent(UID, 9783);
	end
end

if (EVENT == 502) then
	SelectMsg(UID, 2, 539, 4880, NPC, 10, 2147483003);
end

if (EVENT == 610) then
	local status = GetQuestStatus(UID, 540);
	if (status == 0 or status == 4) then
		if (GetQuestStatus(UID, 539) == 2) then
			SelectMsg(UID, 2, 540, 4890, NPC, 10, 1540);
		else
			SelectMsg(UID, 2, -1, 4852, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 540, 4898, NPC, 10, 2147483003);
	end
end

if (EVENT == 1540) then
	SelectMsg(UID, 4, 540, 4891, NPC, 22, 2540, 23, 2147483003);
end

if (EVENT == 2540) then
	local status = GetQuestStatus(UID, 540);
	if ((status == 0 or status == 4) and GetQuestStatus(UID, 539) == 2) then
		SaveEvent(UID, 9787);
	end
end

if (EVENT == 611) then
	if (GetQuestStatus(UID, 540) == 3 and CheckQuestExchange(UID, 2123)) then
		SelectMsg(UID, 4, 540, 4892, NPC, 4006, 3540, 23, 2147483003);
	else
		SelectMsg(UID, 2, 540, 4898, NPC, 10, 2147483003);
	end
end

if (EVENT == 3540) then
	if (GetQuestStatus(UID, 540) == 3 and CheckQuestExchange(UID, 2123)) then
		RunQuestExchange(UID, 2123);
		SaveEvent(UID, 9788);
	end
end

-- Karus players, quests 541-544 (delivery NPC)
if (EVENT == 290) then
	SelectMsg(UID, 2, 541, 4862, NPC, 10, 2147483003);
end

if (EVENT == 300) then
	if (GetQuestStatus(UID, 541) == 1 and HowmuchItem(UID, 910170000) > 0) then
		RobItem(UID, 910170000, 1);
		GiveItem(UID, 910171000, 1);
		SaveEvent(UID, 9810);
		SelectMsg(UID, 2, 541, 4863, NPC, 10, 2147483003);
	else
		SelectMsg(UID, 2, 541, 4862, NPC, 10, 2147483003);
	end
end

if (EVENT == 302) then
	SelectMsg(UID, 2, 541, 4864, NPC, 10, 2147483003);
end

if (EVENT == 510) then
	SelectMsg(UID, 2, 543, 4899, NPC, 10, 2147483003);
end

if (EVENT == 511) then
	if (CheckQuestExchange(UID, 2126)) then
		SelectMsg(UID, 4, 543, 4887, NPC, 4006, 3543, 23, 2147483003);
	else
		SelectMsg(UID, 2, 543, 4884, NPC, 10, 2147483003);
	end
end

if (EVENT == 3543) then
	local status = GetQuestStatus(UID, 543);
	if ((status == 1 or status == 3) and CheckQuestExchange(UID, 2126)) then
		RunQuestExchange(UID, 2126);
		SaveEvent(UID, 9817);
	end
end

if (EVENT == 600) then
	local status = GetQuestStatus(UID, 544);
	if (status == 1) then
		if (CheckGiveSlot(UID, 1) == false) then
			SelectMsg(UID, 2, -1, 4894, NPC, 10, 2147483003);
		else
			if (HowmuchItem(UID, 910173000) == 0) then GiveItem(UID, 910173000, 1); end
			SaveEvent(UID, 9822);
			SelectMsg(UID, 2, 544, 4898, NPC, 10, 2147483003);
		end
	else
		SelectMsg(UID, 2, 544, 4899, NPC, 10, 2147483003);
	end
end

if (EVENT == 602) then
	SelectMsg(UID, 2, 544, 4898, NPC, 10, 2147483003);
end
