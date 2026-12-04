local NPC = 16085;
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 165) then
	SelectMsg(UID, 3, -1, 4131, NPC, 2013, 200, 2014, 300, 2022, 400, 2015, 500,40645,600, 4130, 700, 4404, 900,8656, 1000);
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT ==  200) then
	SelectMsg(UID, 3, -1, 1111, NPC, 4583, 201, 4584, 202, 4585, 203, 4586, 204, 7162, 205, 7163, 206, 4296, 165);
end

if (EVENT == 201) then -- Premium hp potion 100 ea
	ITEMA = HowmuchItem(UID, 889310000);
	if (ITEMA < 1) then
		SelectMsg(UID, 2, -1, 1113, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1112, NPC, 4297, 207, 4296, 200);
	end
end

if (EVENT == 202) then -- Premium hp potion 300 ea   
	ITEMB = HowmuchItem(UID, 889320000);
	if (ITEMB < 1) then
		SelectMsg(UID, 2, -1, 1116, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1115, NPC, 4297, 208, 4296, 200);
	end
end

if (EVENT == 203) then -- Premium mp potion 100 ea   
	ITEMC = HowmuchItem(UID, 889340000);
	if (ITEMC < 1) then
		SelectMsg(UID, 2, -1, 1118, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1117, NPC, 4297, 209, 4296, 200);
	end
end

if (EVENT == 204) then -- Premium mp potion 300 ea
	ITEMD = HowmuchItem(UID, 889350000);
	if (ITEMD < 1) then
		SelectMsg(UID, 2, -1, 1120, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1119, NPC, 4297, 210, 4296, 200);
	end
end

if (EVENT == 205) then -- Premium hp potion 5000 ea   
	ITEME = HowmuchItem(UID, 889330000);
	if (ITEME < 1) then
		SelectMsg(UID, 2, -1, 1669, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1668, NPC, 4297, 211, 4296, 200);
	end
end

if (EVENT == 206) then -- Premium mp potion 5000 ea
	ITEMF = HowmuchItem(UID, 889360000);
	if (ITEMF < 1) then
		SelectMsg(UID, 2, -1, 1671, NPC, 18, 5000);
	else
		SelectMsg(UID, 2, -1, 1670, NPC, 4297, 212, 4296, 200);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 207) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889310000, 1)
		GiveItem(UID, 389310000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end

if (EVENT == 208) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889320000, 1)
		GiveItem(UID, 389320000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end

if (EVENT == 209) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889340000, 1)
		GiveItem(UID, 389340000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end

if (EVENT == 210) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889350000, 1)
		GiveItem(UID, 389350000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end

if (EVENT == 211) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889330000, 1)
		GiveItem(UID, 389330000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end

if (EVENT == 212) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 889360000, 1)
		GiveItem(UID, 389360000, 1)
		SelectMsg(UID, 2, -1, 1114, NPC, 27, -1);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 300) then -- NCS
	NCS = HowmuchItem(UID, 800032000);
	if (NCS > 0) then
		SendNameChange(UID)
	else
		SelectMsg(UID, 2, -1, 4454, NPC, 18, 5000);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 400) then -- Skill ve Stat Point Sifirlama Redisbition Item ile
	REDIST = HowmuchItem(UID, 700001000);
	if (REDIST > 0) then
		SelectMsg(UID, 2, -1, 4456, NPC, 4189, 401, 4190, 402);
	else
		SelectMsg(UID, 2, -1, 4455, NPC, 18, 5000);
	end
end

if (EVENT == 401) then
	Check1 = CheckSkillPoint(UID, 0, 1, 255)
	if (Check1 > 0) then    
		RobItem(UID, 700001000, 1)
		SendStatSkillDistribute(UID) 
	end
end

if (EVENT == 402) then
	GetStat = CheckStatPoint(UID, 1, 500)
	if (GetStat > 0) then    
		RobItem(UID, 700001000, 1)
		SendStatSkillDistribute(UID)
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 500) then
	CLANNCS = HowmuchItem(UID, 800086000);
	if (CLANNCS > 0) then
		Check = isClanLeader(UID)
		if (Check) then 
			SendClanNameChange(UID) 
		else
			SelectMsg(UID, 2, -1, 4671, NPC, 10, -1);
		end
	else
		SelectMsg(UID, 2, -1, 4670, NPC, 18, 5000);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 600) then -- Skill ve Stat Point Sifirlama Redisbition Item ile
	REDISTMID = HowmuchItem(UID, 700008000);
	if (REDISTMID > 0) then
		SelectMsg(UID, 2, -1, 4456, NPC, 4189, 601, 4190, 602);
	else
		SelectMsg(UID, 2, -1, 4455, NPC, 18, 5000);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 700) then
SelectMsg(UID, 3, -1, 8973, NPC, 7040, 1007, 7055, 720,4504,794);
end

if (EVENT == 721) then
	SelectMsg(UID, 11, -1, 4432, NPC);
end

if (EVENT == 720) then
	SelectMsg(UID, 3, -1, 4914, NPC, 4285, 721, 4286, 722, 4287, 723, 4420, 724, 4421, 725, 4589, 726, 4588, 727,7065,728,7064,729,27, -1);
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 722) then
	MINERVAARMOR = HowmuchItem(UID, 508057000);
	if (MINERVAARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 730, 4289, 731, 4290, 732, 4291, 733,4296,720);
	else
		SelectMsg(UID, 2, -1, 8984, NPC, 4080, -1);
	end
end

if (EVENT == 723) then
	MINERVAHELMET = HowmuchItem(UID, 508056000);
	if (MINERVAHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 734, 4293, 735, 4294, 736, 4295, 737,4296,720);
	else
		SelectMsg(UID, 2, -1, 8985, NPC, 4080, -1);
	end
end

if (EVENT == 724) then
	MINERVAARMOR = HowmuchItem(UID, 508057000);
	if (MINERVAARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 738, 4289, 739, 4290, 740, 4291, 741,4296,720);
	else
		SelectMsg(UID, 2, -1, 8984, NPC, 4080, -1);
	end
end

if (EVENT == 725) then
	MINERVAHELMET = HowmuchItem(UID, 508056000);
	if (MINERVAHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 742, 4293, 743, 4294, 744, 4295, 745,4296,720);
	else
		SelectMsg(UID, 2, -1, 8985, NPC, 4080, -1);
	end
end

if (EVENT == 726) then
	MINERVAARMOR = HowmuchItem(UID, 508057000);
	if (MINERVAARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 746, 4289, 747, 4290, 748, 4291, 749,4296,720);
	else
		SelectMsg(UID, 2, -1, 8984, NPC, 4080, -1);
	end
end

if (EVENT == 727) then
	MINERVAHELMET = HowmuchItem(UID, 508056000);
	if (MINERVAHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 750, 4293, 751, 4294, 752, 4295, 753,4296,720);
	else
		SelectMsg(UID, 2, -1, 8985, NPC, 4080, -1);
	end
end

if (EVENT == 728) then
	MINERVAARMOR = HowmuchItem(UID, 508057000);
	if (MINERVAARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 754, 4289, 755, 4290, 756, 4291, 757,4296,720);
	else
		SelectMsg(UID, 2, -1, 8984, NPC, 4080, -1);
	end
end

if (EVENT == 729) then
	MINERVAHELMET = HowmuchItem(UID, 508056000);
	if (MINERVAHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 758, 4293, 759, 4294, 760, 4295, 761,4296,720);
	else
		SelectMsg(UID, 2, -1, 8985, NPC, 4080, -1);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 730) then
SelectMsg(UID, 2, -1, 4903, NPC, 4297, 762,4296,722);
end

if (EVENT == 731) then
SelectMsg(UID, 2, -1, 4904, NPC, 4297, 763,4296,722);
end

if (EVENT == 732) then
SelectMsg(UID, 2, -1, 4905, NPC, 4297, 764,4296,722);
end

if (EVENT == 733) then
SelectMsg(UID, 2, -1, 4906, NPC, 4297, 765,4296,722);
end

if (EVENT == 734) then
SelectMsg(UID, 2, -1, 4907, NPC, 4297, 766,4296,723);
end

if (EVENT == 735) then
SelectMsg(UID, 2, -1, 4908, NPC, 4297, 767,4296,723);
end

if (EVENT == 736) then
SelectMsg(UID, 2, -1, 4909, NPC, 4297, 768,4296,723);
end

if (EVENT == 737) then
SelectMsg(UID, 2, -1, 4910, NPC, 4297, 769,4296,723);
end

if (EVENT == 738) then
SelectMsg(UID, 2, -1, 6489, NPC, 4297, 770,4296,724);
end

if (EVENT == 739) then
SelectMsg(UID, 2, -1, 6490, NPC, 4297, 771,4296,724);
end

if (EVENT == 740) then
SelectMsg(UID, 2, -1, 6491, NPC, 4297, 772,4296,724);
end

if (EVENT == 741) then
SelectMsg(UID, 2, -1, 6492, NPC, 4297, 773,4296,724);
end

if (EVENT == 742) then
SelectMsg(UID, 2, -1, 6493, NPC, 4297, 774,4296,725);
end

if (EVENT == 743) then
SelectMsg(UID, 2, -1, 6494, NPC, 4297, 775,4296,725);
end

if (EVENT == 744) then
SelectMsg(UID, 2, -1, 6495, NPC, 4297, 776,4296,725);
end

if (EVENT == 745) then
SelectMsg(UID, 2, -1, 6496, NPC, 4297, 777,4296,725);
end

if (EVENT == 746) then
SelectMsg(UID, 2, -1, 1127, NPC, 4297, 778,4296,726);
end

if (EVENT == 747) then
SelectMsg(UID, 2, -1, 1128, NPC, 4297, 779,4296,726);
end

if (EVENT == 748) then
SelectMsg(UID, 2, -1, 1129, NPC, 4297, 780,4296,726);
end

if (EVENT == 749) then
SelectMsg(UID, 2, -1, 1130, NPC, 4297, 781,4296,726);
end

if (EVENT == 750) then
SelectMsg(UID, 2, -1, 1131, NPC, 4297, 782,4296,727);
end

if (EVENT == 751) then
SelectMsg(UID, 2, -1, 1132, NPC, 4297, 783,4296,727);
end

if (EVENT == 752) then
SelectMsg(UID, 2, -1, 1133, NPC, 4297, 784,4296,727);
end

if (EVENT == 753) then
SelectMsg(UID, 2, -1, 1134, NPC, 4297, 785,4296,727);
end

if (EVENT == 754) then
SelectMsg(UID, 2, -1, 9058, NPC, 4297, 786,4296,728);
end

if (EVENT == 755) then
SelectMsg(UID, 2, -1, 9059, NPC, 4297, 787,4296,728);
end

if (EVENT == 756) then
SelectMsg(UID, 2, -1, 9060, NPC, 4297, 788,4296,728);
end

if (EVENT == 757) then
SelectMsg(UID, 2, -1, 9061, NPC, 4297, 789,4296,728);
end

if (EVENT == 758) then
SelectMsg(UID, 2, -1, 9062, NPC, 4297, 790,4296,729);
end

if (EVENT == 759) then
SelectMsg(UID, 2, -1, 9063, NPC, 4297, 791,4296,729);
end

if (EVENT == 760) then
SelectMsg(UID, 2, -1, 9064, NPC, 4297, 792,4296,729);
end

if (EVENT == 761) then
SelectMsg(UID, 2, -1, 9065, NPC, 4297, 793,4296,729);
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 762) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508011441, 1,30)
	end
end

if (EVENT == 763) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508011442, 1,30)
	end
end

if (EVENT == 764) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508011443, 1,30)
	end
end

if (EVENT == 765) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508011444, 1,30)
	end
end

if (EVENT == 766) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508013318, 1,30)
	end
end

if (EVENT == 767) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508013319, 1,30)
	end
end

if (EVENT == 768) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508013320, 1,30)
	end
end

if (EVENT == 769) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508013321, 1,30)
	end
end

if (EVENT == 770) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508471453, 1,30)
	end
end

if (EVENT == 771) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508471454, 1,30)
	end
end

if (EVENT == 772) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508471455, 1,30)
	end
end

if (EVENT == 773) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508471456, 1,30)
	end
end

if (EVENT == 774) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508473453, 1,30)
	end
end

if (EVENT == 775) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508473454, 1,30)
	end
end

if (EVENT == 776) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508473455, 1,30)
	end
end

if (EVENT == 777) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508473456, 1,30)
	end
end

if (EVENT == 778) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508051466, 1,30)
	end
end

if (EVENT == 779) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508051467, 1,30)
	end
end

if (EVENT == 780) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508051468, 1,30)
	end
end

if (EVENT == 781) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508051469, 1,30)
	end
end

if (EVENT == 782) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508053466, 1,30)
	end
end

if (EVENT == 783) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508053467, 1,30)
	end
end

if (EVENT == 784) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508053468, 1,30)
	end
end

if (EVENT == 785) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508053469, 1,30)
	end
end

if (EVENT == 786) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508066591, 1,30)
	end
end

if (EVENT == 787) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508066592, 1,30)
	end
end

if (EVENT == 788) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508066593, 1,30)
	end
end

if (EVENT == 789) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508057000, 1)
		GiveItem(UID, 508066594, 1,30)
	end
end

if (EVENT == 790) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508065591, 1,30)
	end
end

if (EVENT == 791) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508065592, 1,30)
	end
end

if (EVENT == 792) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508065593, 1,30)
	end
end

if (EVENT == 793) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 508056000, 1)
		GiveItem(UID, 508065594, 1,30)
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 794) then
	PATHOSGLOVE = HowmuchItem(UID, 800250000);
	if (PATHOSGLOVE > 0) then
		SelectMsg(UID, 3, -1, 748, NPC, 4509, 795, 4510, 796,4296,700);
	else
		SelectMsg(UID, 2, -1, 749, NPC, 18, 5000);
	end
end

if (EVENT == 795) then
	SelectMsg(UID, 3, -1, 750, NPC, 4505, 797, 4506, 798, 4507, 799, 4508, 800,4296,794);
end

if (EVENT == 796) then
	SelectMsg(UID, 3, -1, 751, NPC, 4514, 801, 4515, 802, 4516, 803, 4517, 804,4296,794);
end

if (EVENT == 797) then
SelectMsg(UID, 2, -1, 750, NPC, 4297, 805,4296,795);
end

if (EVENT == 798) then
SelectMsg(UID, 2, -1, 750, NPC, 4297, 806,4296,795);
end

if (EVENT == 799) then
SelectMsg(UID, 2, -1, 750, NPC, 4297, 807,4296,795);
end

if (EVENT == 800) then
SelectMsg(UID, 2, -1, 750, NPC, 4297, 808,4296,795);
end

if (EVENT == 801) then
SelectMsg(UID, 2, -1, 751, NPC, 4297, 809,4296,796);
end

if (EVENT == 802) then
SelectMsg(UID, 2, -1, 751, NPC, 4297, 810,4296,796);
end

if (EVENT == 803) then
SelectMsg(UID, 2, -1, 751, NPC, 4297, 811,4296,796);
end

if (EVENT == 804) then
SelectMsg(UID, 2, -1, 751, NPC, 4297, 812,4296,796);
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 805) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 502573462, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 806) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 503573463, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 807) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID , 504573464, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 808) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 505573465, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 809) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 511573471, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 810) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 512573472, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 811) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID , 513573473, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end

if (EVENT == 812) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800250000, 1)
		GiveItem(UID, 514573474, 1,30)
		SelectMsg(UID, 2, -1, 752, NPC, 27, -1);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 900) then
	EVENTKARIBEDIS = HowmuchItem(UID, 810191000);
	if (EVENTKARIBEDIS > 0) then
		SelectMsg(UID, 3, -1, 106, NPC, 4403, 901, 4404, 902, 4479, 903);
	else
		SelectMsg(UID, 2, -1, 8092, NPC, 10, -1);
	end
end

if (EVENT == 901) then
	SelectMsg(UID, 2, -1, 8093, NPC, 4230, 904, 3005, -1);
end

if (EVENT == 902) then
	SelectMsg(UID, 2, -1, 8095, NPC, 4230, 905, 3005, -1);
end

if (EVENT == 903) then
	SelectMsg(UID, 2, -1, 8102, NPC, 4230, 906, 3005, -1);
end

if (EVENT == 904) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 810191000, 1)
		GiveItem(UID, 700002000, 1)
		SelectMsg(UID, 2, -1 , 8094, NPC, 27, -1);
	end
end

if (EVENT == 905) then
SLOTKONTROL = CheckGiveSlot(UID, 4)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 810191000, 1)
		GiveItem(UID, 379258000, 1)
		GiveItem(UID, 379258000, 1)
		GiveItem(UID, 379258000, 1)
		GiveItem(UID, 379258000, 1)
		SelectMsg(UID, 2, -1 , 8094, NPC, 27, -1);
	end
end

if (EVENT == 906) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 810191000, 1)
		GiveItem(UID, 700001000, 1)
		SelectMsg(UID, 2, -1 , 8094, NPC, 27, -1);
	end
end
--------------------------------------------------------------------------------------------------------------------------
--KC Kýrdýrma
local KnightCash = 0;

if (EVENT == 1000) then
	SelectMsg(UID, 3, -1, 44301, NPC, 8657, 1001, 8658, 1002, 8659, 1003, 8660, 1004, 8661, 1005,8662,1006);
end

if (EVENT == 1001) then -- 100 KnightCash
	ITEMA = HowmuchItem(UID, 700082000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 100;
		RobItem(UID,700082000,1)
		GiveCash(UID,KnightCash);
	end
end

if (EVENT == 1002) then -- 250 KnightCash
	ITEMA = HowmuchItem(UID, 700083000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 250;
		RobItem(UID,700083000,1)
		GiveCash(UID,KnightCash);
	end
end

if (EVENT == 1003) then -- 500 KnightCash
	ITEMA = HowmuchItem(UID, 700084000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 500;
		RobItem(UID,700084000,1)
		GiveCash(UID,KnightCash);
	end
end

if (EVENT == 1004) then -- 1000 KnightCash
	ITEMA = HowmuchItem(UID, 700085000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 1000;
		RobItem(UID,700085000,1)
		GiveCash(UID,KnightCash);
	end
end

if (EVENT == 1005) then -- 2500 KnightCash
	ITEMA = HowmuchItem(UID, 700086000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 2500
		RobItem(UID,700086000,1)
		GiveCash(UID,KnightCash);
	end
end

if (EVENT == 1006) then -- 2500 KnightCash --- Gift
	ITEMA = HowmuchItem(UID, 900086000);
	if (ITEMA == 0) then
		SelectMsg(UID, 2, -1, 44302, NPC, 40326, -1);
	else
		SelectMsg(UID, 2, -1, 44303, NPC, 40326, -1);
		KnightCash = 2500
		RobItem(UID,900086000,1)
		GiveCash(UID,KnightCash);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 1007) then
	SelectMsg(UID, 3, -1, 4901, NPC,4286, 1008, 4287, 1009, 4420, 1010, 4421, 1011, 4589, 1012, 4588, 1013);
end

if (EVENT == 1008) then
	VALARMOR = HowmuchItem(UID, 800180000);
	if (VALARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 1014, 4289, 1015, 4290, 1016, 4291, 1017);
	else
		SelectMsg(UID, 2, -1, 4921, NPC, 18, 5000);
	end
end

if (EVENT == 1009) then
	VALHELMET = HowmuchItem(UID, 800170000);
	if (VALHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 1018, 4293, 1019, 4294, 1020, 4295, 1021);
	else
		SelectMsg(UID, 2, -1, 4911, NPC, 18, 5000);
	end
end

if (EVENT == 1010) then
	GRYPARMOR = HowmuchItem(UID, 800240000);
	if (GRYPARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 1022, 4289, 1023, 4290, 1024, 4291, 1025);
	else
		SelectMsg(UID, 2, -1, 6488, NPC, 18, 5000);
	end
end

if (EVENT == 1011) then
	GRYPHELMET = HowmuchItem(UID, 800230000);
	if (GRYPHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 1026, 4293, 1027, 4294, 1028, 4295, 1029);
	else
		SelectMsg(UID, 2, -1, 6497, NPC, 18, 5000);
	end
end

if (EVENT == 1012) then
	BAHAMUTARMOR = HowmuchItem(UID, 800270000);
	if (BAHAMUTARMOR > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4288, 1030, 4289, 1031, 4290, 1032, 4291, 1033);
	else
		SelectMsg(UID, 2, -1, 1126, NPC, 18, 5000);
	end
end

if (EVENT == 1013) then
	BAHAMUTHELMET = HowmuchItem(UID, 800260000);
	if (BAHAMUTHELMET > 0) then
		SelectMsg(UID, 3, -1, 4902, NPC, 4292, 1034, 4293, 1035, 4294, 1036, 4295, 1037);
	else
		SelectMsg(UID, 2, -1, 1126, NPC, 18, 5000);
	end
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 1014) then
SelectMsg(UID, 2, -1, 4903, NPC, 4297, 1038,4296,1008);
end

if (EVENT == 1015) then
SelectMsg(UID, 2, -1, 4904, NPC, 4297, 1039,4296,1008);
end

if (EVENT == 1016) then
SelectMsg(UID, 2, -1, 4905, NPC, 4297, 1040,4296,1008);
end

if (EVENT == 1017) then
SelectMsg(UID, 2, -1, 4906, NPC, 4297, 1041,4296,1008);
end

if (EVENT == 1018) then
SelectMsg(UID, 2, -1, 4907, NPC, 4297, 1042,4296,1009);
end

if (EVENT == 1019) then
SelectMsg(UID, 2, -1, 4908, NPC, 4297, 1043,4296,1009);
end

if (EVENT == 1020) then
SelectMsg(UID, 2, -1, 4909, NPC, 4297, 1044,4296,1009);
end

if (EVENT == 1021) then
SelectMsg(UID, 2, -1, 4910, NPC, 4297, 1045,4296,1009);
end

if (EVENT == 1022) then
SelectMsg(UID, 2, -1, 6489, NPC, 4297, 1046,4296,1010);
end

if (EVENT == 1023) then
SelectMsg(UID, 2, -1, 6490, NPC, 4297, 1047,4296,1010);
end

if (EVENT == 1024) then
SelectMsg(UID, 2, -1, 6491, NPC, 4297, 1048,4296,1010);
end

if (EVENT == 1025) then
SelectMsg(UID, 2, -1, 6492, NPC, 4297, 1049,4296,1010);
end

if (EVENT == 1026) then
SelectMsg(UID, 2, -1, 6493, NPC, 4297, 1050,4296,1011);
end

if (EVENT == 1027) then
SelectMsg(UID, 2, -1, 6494, NPC, 4297, 1051,4296,1011);
end

if (EVENT == 1028) then
SelectMsg(UID, 2, -1, 6495, NPC, 4297, 1052,4296,1011);
end

if (EVENT == 1029) then
SelectMsg(UID, 2, -1, 6496, NPC, 4297, 1053,4296,1011);
end

if (EVENT == 1030) then
SelectMsg(UID, 2, -1, 1127, NPC, 4297, 1054,4296,1012);
end

if (EVENT == 1031) then
SelectMsg(UID, 2, -1, 1128, NPC, 4297, 1055,4296,1012);
end

if (EVENT == 1032) then
SelectMsg(UID, 2, -1, 1129, NPC, 4297, 1056,4296,1012);
end

if (EVENT == 1033) then
SelectMsg(UID, 2, -1, 1130, NPC, 4297, 1057,4296,1012);
end

if (EVENT == 1034) then
SelectMsg(UID, 2, -1, 1131, NPC, 4297, 1058,4296,1013);
end

if (EVENT == 1035) then
SelectMsg(UID, 2, -1, 1132, NPC, 4297, 1059,4296,1013);
end

if (EVENT == 1036) then
SelectMsg(UID, 2, -1, 1133, NPC, 4297, 1060,4296,1013);
end

if (EVENT == 1037) then
SelectMsg(UID, 2, -1, 1134, NPC, 4297, 1061,4296,1013);
end
--------------------------------------------------------------------------------------------------------------------------
if (EVENT == 1038) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800180000, 1)
		GiveItem(UID, 508011441, 1,30)
	end
end

if (EVENT == 1039) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800180000, 1)
		GiveItem(UID, 508011442, 1,30)
	end
end

if (EVENT == 1040) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800180000, 1)
		GiveItem(UID, 508011443, 1,30)
	end
end

if (EVENT == 1041) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800180000, 1)
		GiveItem(UID, 508011444, 1,30)
	end
end

if (EVENT == 1042) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800170000, 1)
		GiveItem(UID, 508013318, 1,30)
	end
end

if (EVENT == 1043) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800170000, 1)
		GiveItem(UID, 508013319, 1,30)
	end
end

if (EVENT == 1044) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800170000, 1)
		GiveItem(UID, 508013320, 1,30)
	end
end

if (EVENT == 1045) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800170000, 1)
		GiveItem(UID, 508013321, 1,30)
	end
end

if (EVENT == 1046) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800240000, 1)
		GiveItem(UID, 508471453, 1,30)
	end
end

if (EVENT == 1047) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800240000, 1)
		GiveItem(UID, 508471454, 1,30)
	end
end

if (EVENT == 1048) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800240000, 1)
		GiveItem(UID, 508471455, 1,30)
	end
end

if (EVENT == 1049) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800240000, 1)
		GiveItem(UID, 508471456, 1,30)
	end
end

if (EVENT == 1050) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800230000, 1)
		GiveItem(UID, 508473453, 1,30)
	end
end

if (EVENT == 1051) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800230000, 1)
		GiveItem(UID, 508473454, 1,30)
	end
end

if (EVENT == 1052) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800230000, 1)
		GiveItem(UID, 508473455, 1,30)
	end
end

if (EVENT == 1053) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800230000, 1)
		GiveItem(UID, 508473456, 1,30)
	end
end

if (EVENT == 1054) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800270000, 1)
		GiveItem(UID, 508051466, 1,30)
	end
end

if (EVENT == 1055) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800270000, 1)
		GiveItem(UID, 508051467, 1,30)
	end
end

if (EVENT == 1056) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800270000, 1)
		GiveItem(UID, 508051468, 1,30)
	end
end

if (EVENT == 1057) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800270000, 1)
		GiveItem(UID, 508051469, 1,30)
	end
end

if (EVENT == 1058) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800260000, 1)
		GiveItem(UID, 508053466, 1,30)
	end
end

if (EVENT == 1059) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800260000, 1)
		GiveItem(UID, 508053467, 1,30)
	end
end

if (EVENT == 1060) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800260000, 1)
		GiveItem(UID, 508053468, 1,30)
	end
end

if (EVENT == 1061) then
SLOTKONTROL = CheckGiveSlot(UID, 1)
     if SLOTKONTROL == false then
       SelectMsg(UID,2,-1,8898,NPC,10)
         else
		RobItem(UID, 800260000, 1)
		GiveItem(UID, 508053469, 1,30)
	end
end

----------------------------------------------------------------------------------------
if (EVENT == 5000) then
	ShowMap(UID, 450);
end
----------------------------------------------------------------------------------------