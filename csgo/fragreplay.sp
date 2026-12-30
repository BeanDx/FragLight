// Replays an exported round with bots as puppets (CS:GO 1.38.8.1, SourceMod 1.12, 64 tick listen server).
#include <sourcemod>
#include <sdktools>
#include <sdkhooks>
#include <cstrike>
#pragma semicolon 1
#pragma newdecls required
#pragma dynamic 262144

#define MAXP 12
#define MAGIC 0x31524643
#define VT_EMITGRENADE 464      // CBaseCSGrenade::EmitGrenade(Vector, QAngle, Vector, Vector, CBasePlayer*), windows server.dll 1.38.8.1
#define EFL_DIRTY_ABSTRANSFORM (1<<11)
#define RUNUP 32                // ticks of straight run-up in front of t=0 so that legs already move

#define F_ALIVE 1
#define F_GROUND 2
#define F_DUCK 4
#define F_SCOPED 8
#define F_WALK 16
#define F_RELOAD 32
#define F_PLANT 128
#define C4 49                   // item definition index

enum { ST_IDLE, ST_CLEAR, ST_KICK, ST_ADD, ST_RESTART, ST_READY, ST_PLAY };
char g_stName[][] = { "idle", "clearing the map", "kicking bots", "adding bots", "restarting round", "ready", "playing" };
enum { EV_HURT, EV_KILL, EV_BOMB };
enum { ND_SMOKE, ND_FIRE, ND_FLASH, ND_HE, ND_DECOY };
char g_ndName[][] = { "smoke", "fire", "flash", "he", "decoy" };

enum struct Frame {
	float pos[3];
	float vel[3];
	float pitch;
	float yaw;
	int flags;
	int wpn;
	int hp;
	float duck;
}
enum struct Event_t {
	int t;
	int type;
	int a;
	int b;
	int c;
	int dmg;
	int arm;
	int grp;
	int hs;
	int pen;
	int smoke;
	int noscope;
	int blind;
	float pos[3];
	char w[32];
	bool done;
}
enum struct Nade {
	int id;
	int type;
	int thrower;
	int t0;
	int tBoom;
	int tEnd;
	float boom[3];
	int ent;
	int fire;
	int state;
	ArrayList path;
}
enum struct Shot {
	int t;
	int w;
}
enum { HAND_LOOK, HAND_UNLOOK, HAND_DRAW };
enum struct Hand {       // what the POV does with the weapon he holds
	int t;
	int what;
	int hold;     // look: the key stays down, draw: he held this weapon already
	int pick;     // chooses between several animations, see g_vars
}
enum struct Loadout {
	int p;
	int w;
	int paint;
	int seed;
	float wear;
	int st;
	int def;      // model of a knife, 0 = the default one of the team
}
enum struct At {
	int t;
	char cmd[256];
}

// name, item definition index, slot (0 primary 1 pistol 2 knife 3 grenade 4 c4), 1 = full auto, magazine
char g_wName[][] = { "weapon_deagle","weapon_elite","weapon_fiveseven","weapon_glock","weapon_ak47","weapon_aug","weapon_awp","weapon_famas","weapon_g3sg1","weapon_galilar","weapon_m249","weapon_m4a1","weapon_mac10","weapon_p90","weapon_mp5sd","weapon_ump45","weapon_xm1014","weapon_bizon","weapon_mag7","weapon_negev","weapon_sawedoff","weapon_tec9","weapon_taser","weapon_hkp2000","weapon_mp7","weapon_mp9","weapon_nova","weapon_p250","weapon_scar20","weapon_sg556","weapon_ssg08","weapon_knife","weapon_flashbang","weapon_hegrenade","weapon_smokegrenade","weapon_molotov","weapon_decoy","weapon_incgrenade","weapon_c4","weapon_knife_t","weapon_m4a1_silencer","weapon_usp_silencer","weapon_cz75a","weapon_revolver" };
int g_wDef[]  = { 1,2,3,4,7,8,9,10,11,13,14,16,17,19,23,24,25,26,27,28,29,30,31,32,33,34,35,36,38,39,40,42,43,44,45,46,47,48,49,59,60,61,63,64 };
int g_wSlot[] = { 1,1,1,1,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,1,2,1,0,0,0,1,0,0,0,2,3,3,3,3,3,3,4,2,0,1,1,1 };
int g_wAuto[] = { 0,0,0,0,1,1,0,1,1,1,1,1,1,1,1,1,1,1,0,1,0,0,0,0,1,1,0,0,1,1,0,1,0,0,0,0,0,0,0,1,1,0,1,0 };
int g_kDef[] = { 500,503,505,506,507,508,509,512,514,515,516,517,518,519,520,521,522,523,525 };
char g_kName[][] = { "weapon_bayonet","weapon_knife_css","weapon_knife_flip","weapon_knife_gut","weapon_knife_karambit","weapon_knife_m9_bayonet","weapon_knife_tactical","weapon_knife_falchion","weapon_knife_survival_bowie","weapon_knife_butterfly","weapon_knife_push","weapon_knife_cord","weapon_knife_canis","weapon_knife_ursus","weapon_knife_gypsy_jackknife","weapon_knife_outdoor","weapon_knife_stiletto","weapon_knife_widowmaker","weapon_knife_skeleton" };
int g_wClip[] = { 7,30,20,20,30,30,10,25,20,35,100,30,30,50,30,25,7,64,5,150,7,18,1,13,30,30,8,13,20,30,10,0,0,0,0,0,0,0,0,0,25,12,12,8 };

bool g_air;
ArrayList g_way;                      // what crossed the map in this round before t=0: WAY_*, from, to
ArrayList g_panes;                    // breakable things that have to go: entity reference, tick
ArrayList g_jumps;                    // ticks on which the POV leaps over a wall of this map, see Walls
bool g_stand;                         // no run-up before t=0, there is a wall in the way
ConVar cv_posmode, cv_thresh, cv_preroll, cv_floor, cv_hurt, cv_force, cv_elapsed, cv_hidebot, cv_debug, cv_stats, cv_bomb, cv_lag, cv_aircam, cv_scoreT, cv_scoreCT, cv_host, cv_money, cv_skins, cv_phase;

int g_state, g_stTick, g_np, g_nt, g_pov;
char g_dir[PLATFORM_MAX_PATH];
char g_name[MAXP][64]; int g_team[MAXP];
int g_wmap[128], g_nw;                 // data/weapons.txt index -> table index
int g_gloveDef[MAXP], g_glovePaint[MAXP], g_gloveSeed[MAXP]; float g_gloveWear[MAXP];   // model 0 = the default gloves
ArrayList g_frames, g_events, g_nades, g_load, g_at, g_paint;
ArrayList g_fov;                      // m_iFOV of the POV per tick (0 = normal view), -1 = unknown
int g_armor[MAXP], g_helmet[MAXP], g_arm[MAXP], g_zoom[MAXP];
int g_kit, g_kitSeed; float g_kitWear;  // fr_kit: skin to try on the POV's main weapon
bool g_look;
bool g_hostPov;
ArrayList g_eye;                      // eye height of the POV above his feet, per tick
ArrayList g_shots[MAXP], g_reloads[MAXP], g_hand;
int g_handPos, g_seq = -1, g_unlook, g_pick[2];
// Weapons with several draws or looks. CS2 takes the animation by a number that the demo knows, CS:GO by chance:
// item, 0 draw or 1 look, then weight in CS2 and sequence in CS:GO of each
int g_vars[][] = {
	{ 515, 0, 1, 0, 1, 1, 0, 0 }, { 515, 1, 2, 13, 1, 14, 1, 15 }, { 518, 0, 1, 1, 8, 0, 0, 0 }, { 518, 1, 2, 13, 1, 14, 0, 0 },
	{ 517, 0, 1, 1, 8, 0, 0, 0 }, { 517, 1, 2, 14, 1, 13, 0, 0 }, { 521, 0, 1, 0, 8, 1, 0, 0 }, { 521, 1, 2, 13, 1, 14, 0, 0 },
	{ 525, 0, 1, 1, 8, 0, 0, 0 }, { 525, 1, 2, 13, 1, 14, 0, 0 }, { 519, 0, 1, 1, 8, 0, 0, 0 }, { 519, 1, 2, 14, 1, 13, 0, 0 },
	{ 522, 1, 2, 12, 1, 13, 0, 0 }, { 523, 1, 1, 14, 1, 15, 0, 0 }, { 503, 1, 2, 12, 1, 15, 0, 0 }, { 512, 1, 2, 12, 1, 13, 0, 0 },
	{ 1, 1, 2, 7, 1, 8, 0, 0 }, { 64, 0, 1, 3, 8, 4, 0, 0 }, { 23, 0, 1, 3, 8, 4, 0, 0 }
};
float g_varLen[][] = {        // seconds of the looks, the draws are all over in time
	{ 0.0, 0.0, 0.0 }, { 4.1, 4.5, 4.83 }, { 0.0, 0.0, 0.0 }, { 8.3, 6.2, 0.0 }, { 0.0, 0.0, 0.0 }, { 6.2, 4.43, 0.0 }, { 2.2, 1.0, 0.0 }, { 4.93, 6.2, 0.0 },
	{ 0.0, 0.0, 0.0 }, { 6.13, 2.2, 0.0 }, { 0.0, 0.0, 0.0 }, { 6.2, 5.0, 0.0 }, { 3.93, 5.0, 0.0 }, { 4.83, 2.67, 0.0 }, { 6.2, 3.9, 0.0 }, { 5.87, 5.87, 0.0 },
	{ 5.67, 8.5, 0.0 }, { 0.0, 0.0, 0.0 }, { 0.0, 0.0, 0.0 }
};
int g_bot[MAXP], g_idx[MAXPLAYERS + 1];
Frame g_cur[MAXP], g_prev[MAXP];

int g_base, g_t, g_t0, g_ts;           // replay tick = server tick - g_base; g_ts = first simulated tick
bool g_playing, g_ended;
int g_shotPos[MAXP], g_expect[MAXP], g_fired[MAXP], g_retry[MAXP], g_relPos[MAXP];
int g_cmdTick[MAXP], g_traceTick[MAXP], g_switchWait[MAXP], g_noGive[MAXP];
int g_handed[MAXP];                    // reference of what a player got last while the replay runs
float g_lift[MAXP]; int g_btn[MAXP], g_oldBtn[MAXP];
int g_plantAt[MAXP]; bool g_planted[MAXP];   // start of a planting that goes on at t=0; his bomb is on the ground
int g_killIdx = -1;
bool g_giving, g_making, g_skinBroken;
int g_made;                            // entity made by EmitGrenade
Handle g_emit; int g_offOrigin;

float s_err, s_errMax, s_drift, s_driftMax, s_lift, s_ang; int s_n, s_errWho, s_cmds;
float a_err, a_errMax; int a_n, g_late;

public Plugin myinfo = { name = "fragreplay", author = "FragLight", description = "round replay with bots", version = "1.0" };

// ------------------------------------------------------------------ start
public void OnPluginStart()
{
	RegServerCmd("fr_load", Cmd_Load); RegServerCmd("fr_setup", Cmd_Setup); RegServerCmd("fr_play", Cmd_Play);
	RegServerCmd("fr_stop", Cmd_Stop); RegServerCmd("fr_status", Cmd_Status); RegServerCmd("fr_at", Cmd_At); RegServerCmd("fr_kit", Cmd_Kit); RegServerCmd("fr_look", Cmd_Look); RegServerCmd("fr_check", Cmd_Check);
	cv_posmode = CreateConVar("fr_posmode", "2", "0 game movement only, 1 teleport when the error is over fr_threshold, 2 exact origin every tick without breaking interpolation");
	cv_thresh  = CreateConVar("fr_threshold", "2.0", "units, for fr_posmode 1");
	cv_preroll = CreateConVar("fr_preroll", "256", "ticks simulated before the requested start (grenades in the air, smokes, deploy animations)");
	cv_floor   = CreateConVar("fr_floorfix", "1", "keep feet on the floor of this map where it differs");
	cv_hurt    = CreateConVar("fr_hurt", "2", "0 nothing, 1 blood, 2 blood + flinch and punch by the game (health stays scripted)");
	cv_force   = CreateConVar("fr_force", "2400", "ragdoll push of a kill");
	cv_elapsed = CreateConVar("fr_elapsed", "40", "round seconds already gone at t=0, for the HUD clock");
	cv_hidebot = CreateConVar("fr_hidebot", "1", "clear the fake player mark in userinfo (no BOT in front of names)");
	cv_debug   = CreateConVar("fr_debug", "0", "print every shot, hurt, kill, grenade and weapon switch");
	cv_stats   = CreateConVar("fr_stats", "1", "one status line per second");
	cv_bomb    = CreateConVar("fr_bomb", "1", "show a planted bomb");
	cv_lag     = CreateConVar("fr_lag", "0", "whole ticks by which positions and angles run behind the events (camera timing)");
	cv_aircam  = CreateConVar("fr_aircam", "1", "keep the POV camera at its full height in the air (CS:GO lowers it to the head bone there)");
	cv_host    = CreateConVar("fr_host", "0", "0 the host watches the POV bot (best camera), 1 the host is the POV himself (real player HUD); used by the next fr_setup");
	cv_phase   = CreateConVar("fr_phase", "0", "client time of any frame of a steady 60 fps clock (host_framerate 60): fr_play then starts on the tick that fits it, 0 = off");
	cv_skins   = CreateConVar("fr_skins", "1", "weapon skins");
	cv_money   = CreateConVar("fr_money", "-1", "money of the POV, may change while playing, -1 leaves it alone");
	cv_scoreT  = CreateConVar("fr_score_t", "-1", "rounds won by T for the HUD, -1 leaves it alone");
	cv_scoreCT = CreateConVar("fr_score_ct", "-1", "rounds won by CT for the HUD, -1 leaves it alone");
	g_frames = new ArrayList(sizeof(Frame)); g_events = new ArrayList(sizeof(Event_t)); g_nades = new ArrayList(sizeof(Nade));
	g_load = new ArrayList(sizeof(Loadout)); g_at = new ArrayList(sizeof(At)); g_paint = new ArrayList(); g_eye = new ArrayList(); g_fov = new ArrayList();
	for (int p = 0; p < MAXP; p++) { g_shots[p] = new ArrayList(sizeof(Shot)); g_reloads[p] = new ArrayList(); }
	g_hand = new ArrayList(sizeof(Hand)); g_jumps = new ArrayList(); g_way = new ArrayList(7); g_panes = new ArrayList(2);

	HookEvent("player_death", Ev_Death, EventHookMode_Pre);
	HookEvent("weapon_fire", Ev_Fire);
	HookEvent("player_team", Ev_Quiet, EventHookMode_Pre);
	HookEvent("player_disconnect", Ev_Quiet, EventHookMode_Pre);
	HookEvent("server_cvar", Ev_Cvar, EventHookMode_Pre);
	char um[][] = { "TextMsg", "HintText", "KeyHintText", "SayText", "SayText2", "RadioText", "SendAudio", "VoteStart", "AdjustMoney" };
	for (int i = 0; i < sizeof(um); i++) {
		UserMsg id = GetUserMessageId(um[i]);
		if (id != INVALID_MESSAGE_ID) HookUserMessage(id, Um_Block, true);
	}
	AddTempEntHook("EffectDispatch", Te_Effect);
	StartPrepSDKCall(SDKCall_Entity);
	PrepSDKCall_SetVirtual(VT_EMITGRENADE);
	PrepSDKCall_AddParameter(SDKType_Vector, SDKPass_ByValue);
	PrepSDKCall_AddParameter(SDKType_QAngle, SDKPass_ByValue);
	PrepSDKCall_AddParameter(SDKType_Vector, SDKPass_ByValue);
	PrepSDKCall_AddParameter(SDKType_Vector, SDKPass_ByValue);
	PrepSDKCall_AddParameter(SDKType_CBasePlayer, SDKPass_Pointer);
	g_emit = EndPrepSDKCall();
	if (g_emit == null) Err("EmitGrenade call could not be prepared: grenades will be missing");
	ClearBots();
	PrintToServer("[FR] plugin loaded, %d tick/s", RoundToNearest(1.0 / GetTickInterval()));
}

void Err(const char[] fmt, any ...)
{
	char b[512]; VFormat(b, sizeof(b), fmt, 2);
	PrintToServer("[FR] ERROR %s", b);
}
void Dbg(const char[] fmt, any ...)
{
	if (!cv_debug.BoolValue) return;
	char b[512]; VFormat(b, sizeof(b), fmt, 2);
	PrintToServer("[FR] t=%d %s", g_t, b);
}
void ClearBots() { for (int p = 0; p < MAXP; p++) g_bot[p] = 0; for (int i = 0; i <= MAXPLAYERS; i++) g_idx[i] = -1; }
int Bot(int p) { return p < 0 || p >= g_np ? 0 : GetClientOfUserId(g_bot[p]); }

public void OnMapStart() { g_state = ST_IDLE; g_playing = false; ClearBots(); }
public void OnClientDisconnect(int c)
{
	int p = g_idx[c]; g_idx[c] = -1;
	if (p >= 0 && g_state >= ST_READY) { Err("bot %d (%s) left the server", p, g_name[p]); g_bot[p] = 0; }
}
public Action Um_Block(UserMsg id, Protobuf msg, const int[] players, int n, bool reliable, bool init)
{ return g_state > ST_IDLE ? Plugin_Handled : Plugin_Continue; }
public Action Ev_Cvar(Event e, const char[] n, bool nb) { e.BroadcastDisabled = true; return Plugin_Changed; }   // no "Server cvar ... changed" in the chat
public Action Ev_Quiet(Event e, const char[] n, bool nb)
{ if (g_state > ST_IDLE) { e.BroadcastDisabled = true; return Plugin_Changed; } return Plugin_Continue; }

// ------------------------------------------------------------------ files
File Open(const char[] file)
{
	char p[PLATFORM_MAX_PATH], full[PLATFORM_MAX_PATH];
	FormatEx(full, sizeof(full), "%s/%s", g_dir, file);
	File f;
	// OpenFile is relative to the game folder: an absolute path on the same drive is reached by climbing to its root
	if (g_dir[1] == ':') {
		FormatEx(p, sizeof(p), "../../../../../../../..%s/%s", g_dir[2], file);
		f = OpenFile(p, "rb");
	} else f = OpenFile(full, "rb");
	if (f != null) return f;
	BuildPath(Path_SM, p, sizeof(p), "data/fragreplay/%s", file);
	return OpenFile(p, "rb");
}
bool Line(File f, char[] b, int n)
{
	while (!f.EndOfFile() && f.ReadLine(b, n)) {
		int l = strlen(b);
		while (l > 0 && (b[l - 1] == '\n' || b[l - 1] == '\r')) b[--l] = 0;
		if (l > 0) return true;
	}
	return false;
}
int FindW(const char[] n) { for (int i = 0; i < sizeof(g_wName); i++) if (StrEqual(n, g_wName[i])) return i; return -1; }
int WeaponIdx(const char[] name)
{
	char n[40]; strcopy(n, sizeof(n), name);
	if (strncmp(n, "weapon_", 7) != 0) FormatEx(n, sizeof(n), "weapon_%s", name);
	if (StrContains(n, "knife") >= 0 || StrContains(n, "bayonet") >= 0) return FindW(StrEqual(n, "weapon_knife_t") ? "weapon_knife_t" : "weapon_knife");
	return FindW(n);
}

public Action Cmd_Load(int args)
{
	if (args < 1) { Err("usage: fr_load <dir>"); return Plugin_Handled; }
	GetCmdArgString(g_dir, sizeof(g_dir)); StripQuotes(g_dir); TrimString(g_dir);
	ReplaceString(g_dir, sizeof(g_dir), "\\", "/");
	if (g_state >= ST_READY) { g_playing = false; g_state = ST_IDLE; }
	char b[512], c[16][64];
	File f = Open("players.txt");
	if (f == null) { Err("cannot open players.txt in %s", g_dir); return Plugin_Handled; }
	g_np = 0; g_pov = -1;
	while (g_np < MAXP && Line(f, b, sizeof(b))) {
		int off = ((b[0] & 0xFF) == 0xEF && (b[1] & 0xFF) == 0xBB) ? 3 : 0;
		if (ExplodeString(b[off], "\t", c, 5, 64) < 5) { Err("players.txt: bad line %d", g_np); continue; }
		g_team[g_np] = StringToInt(c[2]);
		if (StringToInt(c[3])) g_pov = g_np;
		strcopy(g_name[g_np], 64, c[4]); g_np++;
	}
	delete f;
	if (g_pov < 0) { Err("players.txt has no POV player"); g_pov = 0; }

	f = Open("weapons.txt"); g_nw = 0;
	if (f == null) { Err("cannot open weapons.txt"); return Plugin_Handled; }
	while (g_nw < sizeof(g_wmap) && Line(f, b, sizeof(b))) {
		g_wmap[g_nw] = WeaponIdx(b);
		if (g_wmap[g_nw] < 0) Err("weapon %s is unknown to CS:GO", b);
		g_nw++;
	}
	delete f;

	f = Open("frames.bin");
	if (f == null) { Err("cannot open frames.bin"); return Plugin_Handled; }
	int h[4];
	if (f.Read(h, 4, 4) != 4 || h[0] != MAGIC || h[1] != 1 || h[3] != g_np || g_np < 1) { Err("frames.bin: bad header %x v%d players %d (players.txt %d)", h[0], h[1], h[3], g_np); delete f; g_nt = 0; return Plugin_Handled; }
	g_frames.Clear(); g_nt = h[2];
	Frame fr; int cells[12];
	for (int i = 0; i < g_nt * g_np; i++) {
		if (f.Read(cells, 12, 4) != 12) { Err("frames.bin ends at row %d of %d", i, g_nt * g_np); g_nt = i / g_np; break; }
		for (int k = 0; k < 3; k++) { fr.pos[k] = view_as<float>(cells[k]); fr.vel[k] = view_as<float>(cells[3 + k]); }
		fr.pitch = view_as<float>(cells[6]); fr.yaw = view_as<float>(cells[7]);
		fr.flags = cells[8]; fr.hp = cells[10]; fr.duck = view_as<float>(cells[11]);
		fr.wpn = (cells[9] >= 0 && cells[9] < g_nw) ? g_wmap[cells[9]] : -1;
		g_frames.PushArray(fr);
	}
	delete f;

	g_paint.Clear();
	char pp[PLATFORM_MAX_PATH]; BuildPath(Path_SM, pp, sizeof(pp), "data/fragreplay/paintkits.txt"); f = OpenFile(pp, "rb");
	if (f != null) { while (Line(f, b, sizeof(b))) g_paint.Push(StringToInt(b)); delete f; }
	else Err("no data/fragreplay/paintkits.txt: kits above 1255 are treated as unknown");

	g_eye.Clear(); g_fov.Clear();
	f = Open("povcam.txt");
	if (f != null) {
		while (Line(f, b, sizeof(b))) { c[1][0] = 0; ExplodeString(b, " ", c, 2, 64); g_eye.Push(StringToFloat(c[0])); g_fov.Push(StringToInt(c[1])); }
		delete f;
	}
	for (int p = 0; p < MAXP; p++) { g_armor[p] = 100; g_helmet[p] = 1; }
	f = Open("armor.txt");
	if (f != null) {
		while (Line(f, b, sizeof(b))) if (ExplodeString(b, "\t", c, 3, 64) == 3) { int p = StringToInt(c[0]); if (p >= 0 && p < MAXP) { g_armor[p] = StringToInt(c[1]); g_helmet[p] = StringToInt(c[2]); } }
		delete f;
	}
	PrintToServer("[FR] eye height of the POV: %s", g_eye.Length ? "povcam.txt" : "CS:GO formula");
	g_load.Clear();
	for (int p = 0; p < MAXP; p++) g_gloveDef[p] = 0;
	f = Open("loadout.txt");
	if (f == null) Err("cannot open loadout.txt");
	else {
		Loadout L;
		while (Line(f, b, sizeof(b))) {
			c[6][0] = 0;
			if (ExplodeString(b, "\t", c, 7, 64) < 6) { Err("loadout.txt: bad line: %s", b); continue; }
			if (StrEqual(c[1], "gloves")) {
				int p = StringToInt(c[0]); if (p < 0 || p >= g_np) continue;
				g_gloveDef[p] = StringToInt(c[6]); g_glovePaint[p] = StringToInt(c[2]); g_gloveSeed[p] = StringToInt(c[3]); g_gloveWear[p] = StringToFloat(c[4]);
				continue;
			}
			L.def = StringToInt(c[6]);
			L.p = StringToInt(c[0]); L.w = WeaponIdx(c[1]); L.paint = StringToInt(c[2]); L.seed = StringToInt(c[3]); L.wear = StringToFloat(c[4]); L.st = StringToInt(c[5]);
			if (L.w < 0 || L.p < 0 || L.p >= g_np) { Err("loadout.txt: unknown weapon or player: %s", b); continue; }
			bool known = g_paint.Length ? g_paint.FindValue(L.paint) >= 0 : L.paint <= 1255;
			if (L.paint > 0 && !known) { PrintToServer("[FR] paint kit %d (%s, player %d) does not exist in CS:GO, no skin", L.paint, c[1], L.p); L.paint = 0; }
			g_load.PushArray(L);
		}
		delete f;
	}
	LoadEvents();
	Walls();
	g_way.Clear();
	f = Open("before.bin");
	if (f != null) { any way[7]; while (f.Read(way, 7, 4) == 7) g_way.PushArray(way); delete f; }
	PrintToServer("[FR] loaded: %d players (pov %d), %d ticks, %d hits/kills/bomb events, %d grenades", g_np, g_pov, g_nt, g_events.Length, g_nades.Length);
	return Plugin_Handled;
}

public Action Cmd_Kit(int args)
{
	char b[32]; g_kit = 0; g_kitSeed = 1; g_kitWear = 0.05;
	if (args >= 1) { GetCmdArg(1, b, sizeof(b)); g_kit = StringToInt(b); }
	if (args >= 2) { GetCmdArg(2, b, sizeof(b)); g_kitSeed = StringToInt(b); }
	if (args >= 3) { GetCmdArg(3, b, sizeof(b)); g_kitWear = StringToFloat(b); }
	int c = Bot(g_pov); if (!c || !IsPlayerAlive(c) || g_cur[g_pov].wpn < 0) return Plugin_Handled;
	int w = g_cur[g_pov].wpn, e = FindWeapon(c, w);
	if (e > 0 && g_wSlot[w] < 2) { Strip(c, e); e = Give(g_pov, c, w); if (e > 0) SetEntPropEnt(c, Prop_Send, "m_hActiveWeapon", e); }
	return Plugin_Handled;
}
public Action Cmd_Look(int args)          // fr_look 1: the host is left alone, so that spec_mode 6 and spec_goto of the client work; fr_look 0: back to the POV
{
	char b[8]; GetCmdArg(1, b, sizeof(b)); g_look = StringToInt(b) != 0;
	return Plugin_Handled;
}

int NadeById(int id, Nade n)
{
	for (int i = 0; i < g_nades.Length; i++) { g_nades.GetArray(i, n); if (n.id == id) return i; }
	return -1;
}
void LoadEvents()
{
	Nade n; Event_t e; Shot s; char b[512], c[16][64];
	for (int i = 0; i < g_nades.Length; i++) { g_nades.GetArray(i, n); delete n.path; }
	g_nades.Clear(); g_events.Clear();
	for (int p = 0; p < MAXP; p++) { g_shots[p].Clear(); g_reloads[p].Clear(); }
	g_hand.Clear();
	for (int p = 0; p < MAXP; p++) g_plantAt[p] = 0;
	File f = Open("events.txt");
	if (f == null) { Err("cannot open events.txt"); return; }
	while (Line(f, b, sizeof(b))) {
		int k = ExplodeString(b, "\t", c, sizeof(c), sizeof(c[]));
		int t = StringToInt(c[0]);
		if (k < 3) { Err("events.txt: bad line: %s", b); continue; }
		int a = StringToInt(c[2]);
		if (StrEqual(c[1], "shot") && k >= 4 && a >= 0 && a < g_np) {
			s.w = WeaponIdx(c[3]); s.t = t;
			int m = g_shots[a].Length;
			if (m) { Shot l; g_shots[a].GetArray(m - 1, l); if (s.t <= l.t) s.t = l.t + 1; }  // one shot per tick at most
			g_shots[a].PushArray(s);
		} else if (StrEqual(c[1], "reload") && a >= 0 && a < g_np) g_reloads[a].Push(t);
		else if (StrEqual(c[1], "plant") && a >= 0 && a < g_np) { if (t < 0) g_plantAt[a] = t; }
		else if (a == g_pov && (StrEqual(c[1], "look") || StrEqual(c[1], "unlook") || StrEqual(c[1], "draw"))) {
			Hand h; h.t = t; h.what = c[1][0] == 'l' ? HAND_LOOK : (c[1][0] == 'u' ? HAND_UNLOOK : HAND_DRAW); h.hold = k >= 4 ? StringToInt(c[3]) : 0; h.pick = k >= 5 ? StringToInt(c[4]) : 0;
			g_hand.PushArray(h);
		}
		else if (StrEqual(c[1], "hurt") && k >= 8) {
			Event_t z; e = z;
			e.t = t; e.type = EV_HURT; e.a = a; e.b = StringToInt(c[3]); e.dmg = StringToInt(c[4]); e.arm = StringToInt(c[5]); e.grp = StringToInt(c[6]);
			strcopy(e.w, sizeof(e.w), c[7]); g_events.PushArray(e);
		} else if (StrEqual(c[1], "kill") && k >= 11) {
			Event_t z; e = z;
			e.t = t; e.type = EV_KILL; e.a = a; e.b = StringToInt(c[3]); e.c = StringToInt(c[4]);
			strcopy(e.w, sizeof(e.w), c[5]); ReplaceString(e.w, sizeof(e.w), "weapon_", "");
			e.hs = StringToInt(c[6]); e.pen = StringToInt(c[7]); e.smoke = StringToInt(c[8]); e.noscope = StringToInt(c[9]); e.blind = StringToInt(c[10]);
			g_events.PushArray(e);
		} else if (StrEqual(c[1], "bomb") && k >= 7) {
			Event_t z; e = z;
			e.t = t; e.type = EV_BOMB; e.a = StringToInt(c[3]); strcopy(e.w, sizeof(e.w), c[2]);
			for (int i = 0; i < 3; i++) e.pos[i] = StringToFloat(c[4 + i]);
			g_events.PushArray(e);
		} else if (StrEqual(c[1], "nade") && k >= 5) {
			Nade z; n = z;
			n.id = a; n.t0 = t; n.thrower = StringToInt(c[4]); n.tBoom = 1 << 28; n.tEnd = 1 << 28; n.type = -1;
			for (int i = 0; i < sizeof(g_ndName); i++) if (StrEqual(c[3], g_ndName[i])) n.type = i;
			if (n.type < 0) { Err("unknown grenade %s", c[3]); continue; }
			n.path = new ArrayList(4); g_nades.PushArray(n);
		} else if (StrContains(c[1], "nade") == 0) {
			int i = NadeById(a, n);
			if (i < 0) { Err("events.txt: grenade %d was never thrown", a); continue; }
			if (StrEqual(c[1], "nadepos") && k >= 6) {
				any r[4]; r[0] = t; for (int j = 0; j < 3; j++) r[1 + j] = StringToFloat(c[3 + j]);
				n.path.PushArray(r);
			} else if (StrEqual(c[1], "nadeboom") && k >= 6) { n.tBoom = t; for (int j = 0; j < 3; j++) n.boom[j] = StringToFloat(c[3 + j]); }
			else if (StrEqual(c[1], "nadeend")) n.tEnd = t;
			g_nades.SetArray(i, n);
		} else Err("events.txt: unknown line: %s", b);
	}
	delete f;
}

// ------------------------------------------------------------------ setup
void Set(const char[] name, const char[] val)
{
	ConVar c = FindConVar(name);
	if (c == null) { PrintToServer("[FR] no cvar %s here", name); return; }
	c.SetString(val, true);
}
void ApplyCvars()
{
	char kv[][] = { "sv_cheats 1", "bot_quota_mode normal", "bot_join_after_player 0", "bot_stop 1", "bot_zombie 1", "bot_dont_shoot 1", "bot_chatter off", "sv_duplicate_playernames_ok 1",
		"mp_autoteambalance 0", "mp_limitteams 0", "mp_autokick 0", "mp_warmuptime 0", "mp_do_warmup_period 0", "mp_freezetime 0", "mp_buytime 0", "mp_buy_anywhere 0",
		"mp_ignore_round_win_conditions 1", "mp_round_restart_delay 60", "mp_roundtime 60", "mp_roundtime_defuse 60", "mp_halftime 0", "mp_timelimit 0",
		// the score of an overtime is more than a whole match here: the game would end it and load another map
		"mp_maxrounds 1000", "mp_match_can_clinch 0", "mp_winlimit 0",
		"mp_playercashawards 0", "mp_teamcashawards 0", "mp_solid_teammates 0", "mp_friendlyfire 1", "mp_forcecamera 0", "mp_respawn_immunitytime 0", "mp_weapons_allow_map_placed 0",
		"mp_death_drop_gun 1", "mp_death_drop_grenade 0", "mp_death_drop_defuser 0", "mp_free_armor 2", "mp_warmup_pausetimer 0", "sv_infinite_ammo 0", "sv_ignoregrenaderadio 1",
		"sv_gameinstructor_disable 1", "sv_occlude_players 0", "spec_replay_enable 0", "spec_freeze_time 0", "sv_alltalk 1", "sv_talk_enemy_dead 1",
		"sv_staminalandcost 0", "sv_staminajumpcost 0", "sv_allow_votes 0", "weapon_accuracy_nospread 1", "sv_autobunnyhopping 1", "mp_spec_swapplayersides 0", "sv_hibernate_when_empty 0", "mp_plant_c4_anywhere 1", "cl_headbob_land_dip_amt 0" };
	char p[2][64];
	for (int i = 0; i < sizeof(kv); i++) { ExplodeString(kv[i], " ", p, 2, 64); Set(p[0], p[1]); }
}
int Host() { for (int i = 1; i <= MaxClients; i++) if (IsClientInGame(i) && !IsFakeClient(i)) return i; return 0; }
int CountBots(int team)
{
	int n;
	for (int i = 1; i <= MaxClients; i++) if (IsClientInGame(i) && IsFakeClient(i) && !IsClientSourceTV(i) && !IsClientReplay(i) && (team == 0 || GetClientTeam(i) == team)) n++;
	return n;
}
int Need(int team) { int n; for (int p = 0; p < g_np; p++) if (g_team[p] == team && !(g_hostPov && p == g_pov)) n++; return n; }

// What an earlier replay left on the map. A body that is still drawn when its bot leaves makes the graphics card hang
void Leftovers()
{
	int max = GetMaxEntities(); char n[40];
	for (int i = MaxClients + 1; i < max; i++) if (IsValidEntity(i)) {
		GetEntityClassname(i, n, sizeof(n));
		if (StrContains(n, "_projectile") > 0 || StrEqual(n, "inferno") || StrEqual(n, "cs_ragdoll") || StrEqual(n, "planted_c4") || (StrContains(n, "weapon_") == 0 && GetEntPropEnt(i, Prop_Send, "m_hOwnerEntity") <= 0)) RemoveEntity(i);
	}
}
public Action Cmd_Setup(int args)
{
	if (g_nt < 1) { Err("nothing loaded, use fr_load <dir> first"); return Plugin_Handled; }
	if (MaxClients < g_np + 1) { Err("only %d slots, %d are needed: start the game with -maxplayers_override 16", MaxClients, g_np + 1); return Plugin_Handled; }
	g_playing = false; ClearBots();
	g_state = ST_CLEAR; g_stTick = GetGameTickCount();
	Leftovers();
	ApplyCvars();
	int h = Host();
	g_hostPov = cv_host.BoolValue && h;
	if (h && GetClientTeam(h) != CS_TEAM_SPECTATOR) ChangeClientTeam(h, CS_TEAM_SPECTATOR);
	PrintToServer("[FR] setup started");
	return Plugin_Handled;
}
void SetupTick()
{
	int age = GetGameTickCount() - g_stTick;
	switch (g_state) {
		case ST_CLEAR: if (age > 16) { Set("bot_quota", "0"); ServerCommand("bot_kick"); g_state = ST_KICK; g_stTick = GetGameTickCount(); }
		case ST_KICK: {
			if (CountBots(0) == 0 && age > 16) { g_state = ST_ADD; g_stTick = GetGameTickCount(); }
			else if (age > 640) { Err("old bots do not leave"); g_state = ST_IDLE; }
		}
		case ST_ADD: {
			int t = CountBots(2), ct = CountBots(3);
			if (t == Need(2) && ct == Need(3)) { Assign(); return; }
			if (t > Need(2) || ct > Need(3)) { Err("too many bots (T %d CT %d)", t, ct); g_state = ST_IDLE; return; }
			if (age > 1280) { Err("bots did not join: T %d of %d, CT %d of %d", t, Need(2), ct, Need(3)); g_state = ST_IDLE; return; }
			if (age % 16 == 0) ServerCommand(t < Need(2) ? "bot_add_t" : "bot_add_ct");
		}
		case ST_RESTART: if (age > 160) {
			GameRules_SetProp("m_bFreezePeriod", 0); GameRules_SetProp("m_bWarmupPeriod", 0);
			g_state = ST_READY; HideBots();
			PrintToServer("[FR] READY");
		}
	}
}
void Assign()
{
	for (int p = 0; p < g_np; p++) for (int i = 1; i <= MaxClients; i++) {
		if (g_bot[p] || !IsClientInGame(i) || IsClientSourceTV(i) || g_idx[i] >= 0) continue;
		bool host = g_hostPov && p == g_pov;
		if (IsFakeClient(i) == host || (!host && GetClientTeam(i) != g_team[p])) continue;
		if (host) {
			ChangeClientTeam(i, g_team[p]);
			SDKUnhook(i, SDKHook_OnTakeDamage, Hk_Damage); SDKUnhook(i, SDKHook_TraceAttack, Hk_Trace); SDKUnhook(i, SDKHook_WeaponCanUse, Hk_CanUse); SDKUnhook(i, SDKHook_WeaponDrop, Hk_Drop);
			SDKUnhook(i, SDKHook_PreThink, Hk_PreThink); SDKUnhook(i, SDKHook_PostThink, Hk_PostThink); SDKUnhook(i, SDKHook_PostThinkPost, Hk_PostThinkPost);
		}
		g_bot[p] = GetClientUserId(i); g_idx[i] = p;
		if (!host) SetClientName(i, g_name[p]);
		SDKHook(i, SDKHook_OnTakeDamage, Hk_Damage); SDKHook(i, SDKHook_TraceAttack, Hk_Trace);
		SDKHook(i, SDKHook_WeaponCanUse, Hk_CanUse); SDKHook(i, SDKHook_WeaponDrop, Hk_Drop);
		SDKHook(i, SDKHook_PreThink, Hk_PreThink); SDKHook(i, SDKHook_PostThink, Hk_PostThink); SDKHook(i, SDKHook_PostThinkPost, Hk_PostThinkPost);
	}
	ServerCommand("mp_warmup_end; mp_restartgame 1");
	g_state = ST_RESTART; g_stTick = GetGameTickCount();
}
// player_info_t in the userinfo table: version 8, xuid 8, name 128, userid 4, guid 33(+3), friendsid 4, friendsname 128, fakeplayer 1
void HideBots()
{
	if (!cv_hidebot.BoolValue) return;
	int tb = FindStringTable("userinfo");
	if (tb == INVALID_STRING_TABLE) { Err("no userinfo table"); return; }
	char d[512];
	for (int p = 0; p < g_np; p++) {
		int c = Bot(p); if (!c) continue;
		int len = GetStringTableDataLength(tb, c - 1);
		if (len < 317 || len > sizeof(d)) { Err("userinfo of player %d has %d bytes, BOT mark stays", p, len); return; }
		GetStringTableData(tb, c - 1, d, sizeof(d));
		if (cv_debug.BoolValue) PrintToServer("[FR] userinfo %d: len %d, byte 316 = %d, name %s", p, len, d[316], d[16]);
		if (d[316] == 0 && StrEqual(d[16], g_name[p])) continue;
		d[316] = 0;                                        // the engine adds (1) to a name that is taken and replaces some characters
		for (int i = 16; i < 144; i++) d[i] = 0;
		strcopy(d[16], 127, g_name[p]);
		SetStringTableData(tb, c - 1, d, len);
	}
}

// ------------------------------------------------------------------ hooks on players
public Action Te_Effect(const char[] te, const int[] players, int n, float delay)
{
	if (!g_playing || !Bot(g_pov)) return Plugin_Continue;
	float o[3], q[3], e[3]; char nm[64];
	o[0] = TE_ReadFloat("m_vOrigin.x"); o[1] = TE_ReadFloat("m_vOrigin.y"); o[2] = TE_ReadFloat("m_vOrigin.z");
	q[0] = TE_ReadFloat("m_vStart.x"); q[1] = TE_ReadFloat("m_vStart.y"); q[2] = TE_ReadFloat("m_vStart.z");
	GetClientEyePosition(Bot(g_pov), e);
	ReadStringTable(FindStringTable("EffectDispatch"), TE_ReadNum("m_iEffectName"), nm, sizeof(nm));
	int ent = TE_ReadNum("entindex");
	// his own blood would hang right in front of his camera (a spectator sees it, the player in CS2 does not)
	if (StrContains(nm, "blood", false) >= 0 && (ent == Bot(g_pov) || GetVectorDistance(o, e) < 70.0)) { Dbg("blood of the POV left out (%s)", nm); return Plugin_Stop; }
	if (cv_debug.IntValue > 0 && StrContains(nm, "Impact") < 0 && StrContains(nm, "GunshotSplash") < 0) PrintToServer("[FR] t=%d effect %s ent %d (player %d) origin %.0f %.0f %.0f start %.0f %.0f %.0f magnitude %.1f scale %.1f, %.0f units from the pov", g_t, nm, ent, ent > 0 && ent <= MaxClients ? g_idx[ent] : -1, o[0], o[1], o[2], q[0], q[1], q[2], TE_ReadFloat("m_flMagnitude"), TE_ReadFloat("m_flScale"), GetVectorDistance(o, e));
	return Plugin_Continue;
}
public Action Hk_Damage(int v, int &att, int &infl, float &dmg, int &type) { return Plugin_Handled; }
public Action Hk_Trace(int v, int &att, int &infl, float &dmg, int &type, int &ammo, int hb, int hg)
{
	int p = g_idx[v];
	if (p >= 0 && dmg > 0.0) g_traceTick[p] = GetGameTickCount();
	return Plugin_Continue;
}
public Action Hk_CanUse(int c, int w) { return g_giving ? Plugin_Continue : Plugin_Handled; }
// the game takes the bomb out of the hands of a bot on some bomb sites, on every tick again: he keeps it as long as the demo says so
public Action Hk_Drop(int c, int w)
{
	int p = g_idx[c];
	if (!g_playing || p < 0 || w <= 0 || !IsPlayerAlive(c) || GetClientHealth(c) <= 0 || Def(w) != C4) return Plugin_Continue;
	Frame f; f = g_cur[p];
	return (f.flags & F_ALIVE) && f.wpn >= 0 && g_wDef[f.wpn] == C4 ? Plugin_Handled : Plugin_Continue;
}
// Gives a weapon during the replay. What he got before and did not keep goes away: the game ends with an error when
// it has more than 2048 things
int HandOver(int p, int c, int w)
{
	int old = g_handed[p] ? EntRefToEntIndex(g_handed[p]) : -1;
	if (old > MaxClients && Def(old) == g_wDef[w] && GetEntPropEnt(old, Prop_Send, "m_hOwnerEntity") <= 0) RemoveEntity(old);
	int e = Give(p, c, w);
	g_handed[p] = e > 0 ? EntIndexToEntRef(e) : 0;
	return e;
}

public Action Ev_Death(Event e, const char[] name, bool nb)
{
	if (g_state == ST_IDLE) return Plugin_Continue;
	if (g_killIdx < 0) { e.BroadcastDisabled = true; return Plugin_Changed; }
	Event_t k; g_events.GetArray(g_killIdx, k);
	int hlp = Bot(k.c), at = Bot(k.a);
	e.SetInt("attacker", at ? GetClientUserId(at) : 0);
	e.SetInt("assister", hlp ? GetClientUserId(hlp) : 0); e.SetBool("assistedflash", false);
	e.SetString("weapon", k.w); e.SetBool("headshot", k.hs != 0); e.SetInt("penetrated", k.pen);
	e.SetBool("thrusmoke", k.smoke != 0); e.SetBool("noscope", k.noscope != 0); e.SetBool("attackerblind", k.blind != 0);
	e.SetInt("dominated", 0); e.SetInt("revenge", 0); e.SetInt("wipe", 0); e.SetBool("noreplay", true);
	return Plugin_Changed;
}
public void Ev_Fire(Event e, const char[] name, bool nb)
{
	if (!g_playing) return;
	int c = GetClientOfUserId(e.GetInt("userid")); int p = c ? g_idx[c] : -1;
	if (p < 0) return;
	char w[40]; e.GetString("weapon", w, sizeof(w));
	int i = WeaponIdx(w);
	if (i >= 0 && g_wSlot[i] < 2) { g_fired[p]++; Dbg("fire %d %s", p, w); }
}

// ------------------------------------------------------------------ weapons
int Def(int ent) { return GetEntProp(ent, Prop_Send, "m_iItemDefinitionIndex"); }
bool HasKnife(int e) { char n[32]; GetEntityClassname(e, n, sizeof(n)); return StrContains(n, "weapon_knife") == 0 || StrEqual(n, "weapon_bayonet"); }
int FindWeapon(int c, int w)
{
	bool knife = g_wSlot[w] == 2 && g_wDef[w] != 31;
	for (int i = 0; i < 64; i++) {
		int e = GetEntPropEnt(c, Prop_Send, "m_hMyWeapons", i);
		if (e > 0 && (knife ? HasKnife(e) : Def(e) == g_wDef[w])) return e;
	}
	return -1;
}
void Strip(int c, int w) { RemovePlayerItem(c, w); RemoveEntity(w); }

int Give(int p, int c, int w)
{
	if (g_wSlot[w] < 2) { int old = GetPlayerWeaponSlot(c, g_wSlot[w]); if (old > 0) Strip(c, old); }
	bool knife = g_wSlot[w] == 2 && g_wDef[w] != 31;
	char cls[40]; strcopy(cls, sizeof(cls), g_wName[w]);
	if (knife) for (int i = 0; i < g_load.Length; i++) {
		Loadout K; g_load.GetArray(i, K);
		if (K.p == p && K.w == w) for (int k = 0; k < sizeof(g_kDef); k++) if (g_kDef[k] == K.def) strcopy(cls, sizeof(cls), g_kName[k]);
	}
	g_giving = true;
	int e = GivePlayerItem(c, cls);
	if (e > 0 && GetEntPropEnt(e, Prop_Send, "m_hOwnerEntity") != c) EquipPlayerWeapon(c, e);
	g_giving = false;
	if (e <= 0) { Err("cannot give %s to player %d", g_wName[w], p); return -1; }
	if (g_wSlot[w] != 2 && Def(e) != g_wDef[w]) { PrintToServer("[FR] %s came as item %d, corrected to %d", g_wName[w], Def(e), g_wDef[w]); SetEntProp(e, Prop_Send, "m_iItemDefinitionIndex", g_wDef[w]); }
	Loadout L;
	for (int i = 0; i < g_load.Length && !g_skinBroken && cv_skins.BoolValue; i++) {
		g_load.GetArray(i, L);
		if (L.p != p || L.w != w || (L.paint <= 0 && !(g_kit > 0 && p == g_pov && !knife)) || (g_wSlot[w] >= 2 && !knife)) continue;
		// a native error only ends this inner call, not the whole tick
		Call_StartFunction(null, ApplySkin); Call_PushCell(e); Call_PushCell(i);
		if (Call_Finish() != SP_ERROR_NONE) { g_skinBroken = true; Err("skins are refused: FollowCSGOServerGuidelines is \"yes\" in sourcemod/configs/core.cfg"); }
	}
	return e;
}
public void ApplySkin(int e, int i)
{
	Loadout L; g_load.GetArray(i, L);
	if (g_kit > 0 && L.p == g_pov && g_wSlot[L.w] < 2) { L.paint = g_kit; L.seed = g_kitSeed; L.wear = g_kitWear; }
	SetEntProp(e, Prop_Send, "m_iItemIDLow", -1); SetEntProp(e, Prop_Send, "m_iItemIDHigh", -1);
	SetEntProp(e, Prop_Send, "m_nFallbackPaintKit", L.paint); SetEntProp(e, Prop_Send, "m_nFallbackSeed", L.seed);
	SetEntPropFloat(e, Prop_Send, "m_flFallbackWear", L.wear); SetEntProp(e, Prop_Send, "m_nFallbackStatTrak", L.st);
	if (g_wSlot[L.w] == 2) SetEntProp(e, Prop_Send, "m_iEntityQuality", 3);
	else if (L.st >= 0) SetEntProp(e, Prop_Send, "m_iEntityQuality", 9);
}
// Gloves are an entity that the player wears; the arms of the player model have to go for it
public void ApplyGloves(int c, int p)
{
	int old = GetEntPropEnt(c, Prop_Send, "m_hMyWearables"); if (old > 0) RemoveEntity(old);
	int e = CreateEntityByName("wearable_item"); if (e <= 0) { Err("cannot make gloves"); return; }
	SetEntPropString(c, Prop_Send, "m_szArmsModel", "");
	SetEntProp(e, Prop_Send, "m_iItemIDLow", -1); SetEntProp(e, Prop_Send, "m_iItemIDHigh", -1);
	SetEntProp(e, Prop_Send, "m_iItemDefinitionIndex", g_gloveDef[p]);
	SetEntProp(e, Prop_Send, "m_nFallbackPaintKit", g_glovePaint[p]); SetEntProp(e, Prop_Send, "m_nFallbackSeed", g_gloveSeed[p]);
	SetEntPropFloat(e, Prop_Send, "m_flFallbackWear", g_gloveWear[p]);
	SetEntPropEnt(e, Prop_Data, "m_hOwnerEntity", c); SetEntPropEnt(e, Prop_Data, "m_hParent", c); SetEntPropEnt(e, Prop_Data, "m_hMoveParent", c);
	SetEntProp(e, Prop_Send, "m_bInitialized", 1);
	DispatchSpawn(e);
	SetEntPropEnt(c, Prop_Send, "m_hMyWearables", e);
	SetEntProp(c, Prop_Send, "m_nBody", 1);
}
void Equip(int p, int c)
{
	for (int i = 0; i < 64; i++) { int e = GetEntPropEnt(c, Prop_Send, "m_hMyWeapons", i); if (e > 0) Strip(c, e); }
	// of several weapons for one slot the one that is held first is given, the others are swapped in when they are used
	int first[2] = { -1, -1 }; Frame f; Loadout L;
	if (g_gloveDef[p] > 0 && !g_skinBroken && cv_skins.BoolValue) { Call_StartFunction(null, ApplyGloves); Call_PushCell(c); Call_PushCell(p); if (Call_Finish() != SP_ERROR_NONE) Err("gloves failed"); }
	for (int t = g_ts < 0 ? 0 : g_ts; t < g_nt; t++) {
		g_frames.GetArray(t * g_np + p, f);
		if (f.wpn >= 0 && g_wSlot[f.wpn] < 2 && first[g_wSlot[f.wpn]] < 0) first[g_wSlot[f.wpn]] = f.wpn;
	}
	bool knife;
	for (int i = 0; i < g_load.Length; i++) {
		g_load.GetArray(i, L); if (L.p != p) continue;
		int s = g_wSlot[L.w];
		if (s < 2) { if (first[s] < 0) first[s] = L.w; if (first[s] != L.w) continue; }
		if (s == 2) knife = true;
		Give(p, c, L.w);
	}
	if (!knife) Give(p, c, WeaponIdx(g_team[p] == 2 ? "weapon_knife_t" : "weapon_knife"));
	g_arm[p] = g_armor[p]; SetEntProp(c, Prop_Send, "m_bHasHelmet", g_helmet[p]);
}

// ------------------------------------------------------------------ frames and positions
void GetFrame(int p, int t, Frame f)
{
	int i = t < 0 ? 0 : (t >= g_nt ? g_nt - 1 : t);
	g_frames.GetArray(i * g_np + p, f);
	if (t >= g_nt) { f.vel = view_as<float>({ 0.0, 0.0, 0.0 }); f.flags &= ~F_RELOAD; }
	else if (t < 0) {
		int k = t < -RUNUP ? -RUNUP : t; if (g_stand && p == g_pov) k = 0;
		float dt = GetTickInterval() * float(k);
		f.pos[0] += f.vel[0] * dt; f.pos[1] += f.vel[1] * dt;
		f.flags |= F_GROUND;            // nobody hangs in the air before the start
		f.vel[2] = 0.0;
		if (t < -RUNUP || k == 0) f.vel = view_as<float>({ 0.0, 0.0, 0.0 });
	}
	int lag = cv_lag.IntValue;
	if (lag > 0 && (f.flags & F_ALIVE)) {   // positions and angles of an earlier tick, state and events of this one
		Frame q; int j = t - lag; float dt = 0.0;
		if (j < 0) { dt = GetTickInterval() * float(j < -RUNUP ? -RUNUP : j); j = 0; }
		if (j >= g_nt) j = g_nt - 1;
		g_frames.GetArray(j * g_np + p, q);
		f.pos = q.pos; f.pos[0] += q.vel[0] * dt; f.pos[1] += q.vel[1] * dt;
		if (t >= 0 && t < g_nt) f.vel = q.vel;
		f.pitch = q.pitch; f.yaw = q.yaw; f.duck = q.duck;
		if (t >= lag) f.flags = (f.flags & ~F_GROUND) | (q.flags & F_GROUND);
	}
}
// Same as SetAbsOrigin of the game: local origin + "matrix is dirty" flag. Teleport() would also raise m_ubInterpolationFrame,
// after which the client does not interpolate and a moving camera stutters.
void SilentOrigin(int ent, const float pos[3])
{
	SetEntPropVector(ent, Prop_Data, "m_vecOrigin", pos); SetEntPropVector(ent, Prop_Data, "m_vecAbsOrigin", pos);
	SetEntProp(ent, Prop_Data, "m_iEFlags", GetEntProp(ent, Prop_Data, "m_iEFlags") | EFL_DIRTY_ABSTRANSFORM);
	if (!g_offOrigin) g_offOrigin = FindDataMapInfo(ent, "m_vecOrigin");
	ChangeEdictState(ent, g_offOrigin);
}
public bool Tr_World(int ent, int mask, any d)
{
	if (ent <= MaxClients) return ent == 0;
	char n[32]; GetEntityClassname(ent, n, sizeof(n));
	return StrContains(n, "weapon_") != 0 && StrContains(n, "_projectile") < 0 && !StrEqual(n, "planted_c4") && !StrEqual(n, "cs_ragdoll");
}
void Hull(const float a[3], const float b[3], float r, float h, bool &solid, float &z)
{
	float mn[3], mx[3]; mn[0] = -r; mn[1] = -r; mx[0] = r; mx[1] = r; mx[2] = h;
	Handle tr = TR_TraceHullFilterEx(a, b, mn, mx, MASK_PLAYERSOLID, Tr_World);
	float e[3]; TR_GetEndPosition(e, tr); z = e[2]; solid = TR_StartSolid(tr) || TR_AllSolid(tr);
	delete tr;
}
void FloorFix(int p, Frame f, float out[3])
{
	out = f.pos;
	if (!cv_floor.BoolValue) { g_lift[p] = 0.0; return; }
	float want, a[3], b[3], z, h = f.duck > 0.5 ? 54.0 : 72.0; bool solid, found;
	a = f.pos; b = f.pos;
	if (f.flags & F_GROUND) {
		// from a step above the target down to a step below it; near walls that stand a bit differently use a thin hull
		float up[] = { 18.0, 6.0, 1.0, 32.0 }; float rad[] = { 16.0, 8.0 };
		for (int r = 0; r < 2 && !found; r++) for (int i = 0; i < 4 && !found; i++) {
			a[2] = f.pos[2] + up[i]; b[2] = f.pos[2] - 18.0;
			Hull(a, b, rad[r], h, solid, z);
			if (!solid) { found = true; want = z - f.pos[2]; if (want < -17.5) want = 0.0; }
		}
		if (FloatAbs(want) < 1.0) want = 0.0;   // rounding of floors, not a different map
	} else {
		Hull(a, a, 8.0, h, solid, z);
		for (float u = 4.0; solid && u <= 32.0; u += 4.0) { a[2] = f.pos[2] + u; Hull(a, a, 8.0, h, solid, z); if (!solid) want = u; }
	}
	if (p == g_pov && !g_hostPov && want < 0.0) want = 0.0;      // a body below the camera pulls it down, and nobody sees this one
	float d = want - g_lift[p];                  // no jumps of the camera: at most 1.5 units a tick
	g_lift[p] += d > 1.5 ? 1.5 : (d < -1.5 ? -1.5 : d);
	out[2] += g_lift[p];
}

// ---- walls that only this version of the map has. The game hangs as soon as it draws from inside of one or from outside
// of the world, so the POV stops at the last free place and goes on from the next one.
void EyeAt(int t, float e[3])
{
	Frame f; g_frames.GetArray(t * g_np + g_pov, f);
	e = f.pos; e[2] += t < g_eye.Length ? view_as<float>(g_eye.Get(t)) : 64.0 - 18.0 * f.duck;
}
bool Inside(float e[3]) { return TR_PointOutsideWorld(e) || (TR_GetPointContents(e) & 1) != 0; }
bool PovAlive(int t) { Frame f; g_frames.GetArray(t * g_np + g_pov, f); return (f.flags & F_ALIVE) != 0; }
// room around the eye too: the body is moved a little on uneven floors
bool Clear(int t)
{
	float e[3], q[3]; EyeAt(t, e);
	if (Inside(e)) return false;
	for (int i = 0; i < 6; i++) { q = e; q[i / 2] += i % 2 ? 8.0 : -8.0; if (Inside(q)) return false; }
	return true;
}
void Walls()
{
	g_jumps.Clear(); g_stand = false;
	if (g_nt < 1) return;
	int places, ticks, longest, first = -1; float a[3], b[3], m[3];
	bool[] bad = new bool[g_nt];
	for (int t = 0; t < g_nt; t++) {
		if (!PovAlive(t)) continue;
		EyeAt(t, b); bad[t] = Inside(b);
		// a thin wall between two ticks
		if (!bad[t] && t > 0 && PovAlive(t - 1)) { for (int i = 0; i < 3; i++) m[i] = (a[i] + b[i]) * 0.5; bad[t] = Inside(m); }
		a = b;
	}
	for (int t = 0; t < g_nt; t++) {
		if (!bad[t]) continue;
		int last = t; while (last + 1 < g_nt && bad[last + 1]) last++;
		int from = t - 1, to = last + 1;
		while (from >= 0 && t - from < 64 && !(PovAlive(from) && Clear(from))) from--;
		if (from < 0 || !Clear(from)) from = t - 1;
		while (to < g_nt && PovAlive(to) && (bad[to] || !Clear(to)) && to - last < 64) { if (bad[to]) last = to; to++; }
		if (to >= g_nt || !PovAlive(to)) to = -1;
		int end = to < 0 ? last + 1 : to;
		// a clip that begins there for long can't be replayed: fr_check says so
		if (from < 0 && (to < 0 || to > 128)) { t = end; continue; }
		int half = from < 0 ? -1 : (to < 0 ? g_nt : (from + to) / 2);
		for (int k = from + 1; k < end; k++) {
			Frame f, s; int src = k <= half ? from : to;
			g_frames.GetArray(src * g_np + g_pov, s); g_frames.GetArray(k * g_np + g_pov, f);
			f.pos = s.pos; f.vel = view_as<float>({ 0.0, 0.0, 0.0 }); f.duck = s.duck; f.flags = (f.flags & ~F_GROUND) | (s.flags & F_GROUND);
			g_frames.SetArray(k * g_np + g_pov, f);
			if (k < g_eye.Length && src < g_eye.Length) g_eye.Set(k, g_eye.Get(src));
		}
		if (from >= 0 && to >= 0) g_jumps.Push(half + 1);
		places++; ticks += end - from - 1; if (end - from - 1 > longest) longest = end - from - 1; if (first < 0) first = t;
		t = end - 1;
	}
	// the way to the start
	Frame f; g_frames.GetArray(g_pov, f); EyeAt(0, a);
	for (int k = 1; k <= RUNUP && !g_stand; k++) { b = a; b[0] -= f.vel[0] * GetTickInterval() * k; b[1] -= f.vel[1] * GetTickInterval() * k; g_stand = Inside(b); }
	if (places) PrintToServer("[FR] WALLS the POV goes through %d walls of this map (first t=%d): stops for %d ticks, %d at once", places, first, ticks, longest);
}

// fr_check [tick]: does this map have room where the demo has players? Per player the biggest floor lift and the ticks inside solid; for the POV
// also his start point (default t=0): outside of the world or with the eye in solid means that the data does not belong to this map.
public Action Cmd_Check(int args)
{
	if (g_nt < 1) { Err("nothing is loaded"); return Plugin_Handled; }
	char b[16]; int start; if (args >= 1) { GetCmdArg(1, b, sizeof(b)); start = StringToInt(b); }
	Frame f; float w[3], e[3], z; bool solid; int bad;
	for (int p = 0; p < g_np; p++) {
		float old = g_lift[p], up = 0.0; int tu, ins, first = -1, eyes, outs, n;
		g_lift[p] = 0.0;
		for (int t = 0; t < g_nt; t++) {
			GetFrame(p, t, f); if (!(f.flags & F_ALIVE)) continue;
			FloorFix(p, f, w); n++;
			if (FloatAbs(g_lift[p]) > FloatAbs(up)) { up = g_lift[p]; tu = t; }
			e = w; e[2] += 2.0; Hull(e, e, 6.0, f.duck > 0.5 ? 50.0 : 68.0, solid, z);
			if (solid) { ins++; if (first < 0) first = t; }
			e = f.pos; e[2] += 64.0 - 18.0 * f.duck;
			bool out = TR_PointOutsideWorld(e), eye = (TR_GetPointContents(e) & 1) != 0;
			if (out) outs++; if (eye) eyes++;
			if (p == g_pov && t == start && (out || eye || solid)) { bad = out ? 3 : (eye ? 2 : 1); }
		}
		g_lift[p] = old;
		PrintToServer("[FR] CHECK player %d%s: %d ticks, biggest lift %.1f at t=%d, body in solid %d ticks (first t=%d), eye in solid %d, outside the world %d", p, p == g_pov ? " (pov)" : "", n, up, tu, ins, first, eyes, outs);
	}
	PrintToServer("[FR] CHECK pov start %s", bad == 0 ? "ok" : (bad == 1 ? "BODY IN SOLID" : (bad == 2 ? "EYE IN SOLID" : "OUTSIDE THE WORLD")));
	return Plugin_Handled;
}

// ---- window glass, vent covers and the like. The demo does not tell when one breaks, but nobody can be where a whole one is.
// fr_setup restarts the round, which makes all of them whole again.
enum { WAY_STAND, WAY_DUCK, WAY_SHOT, WAY_NADE };
#define PANES 256
// Whether something on its way from a to b runs into the thing. What a body only stands on does not count
bool Touches(int ent, int way, const float a[3], const float b[3], float r)
{
	float mn[3], mx[3]; mn[0] = -r; mn[1] = -r; mx[0] = r; mx[1] = r;
	if (way == WAY_NADE) { mn[2] = -r; mx[2] = r; } else { mn[2] = 8.0; mx[2] = way == WAY_DUCK ? 46.0 : 64.0; }
	TR_ClipRayHullToEntity(a, b, mn, mx, MASK_ALL, ent);
	return TR_DidHit() || TR_StartSolid();
}
bool Walks(int ent, int p, int t, float r)
{
	Frame f, q; g_frames.GetArray(t * g_np + p, f); g_frames.GetArray((t > 0 ? t - 1 : 0) * g_np + p, q);
	return (f.flags & F_ALIVE) && (q.flags & F_ALIVE) && Touches(ent, f.duck > 0.5 ? WAY_DUCK : WAY_STAND, q.pos, f.pos, r);
}
bool Near(const float a[3], const float b[3], const float mn[3], const float mx[3])
{
	for (int k = 0; k < 3; k++) if ((a[k] < mn[k] && b[k] < mn[k]) || (a[k] > mx[k] && b[k] > mx[k])) return false;
	return true;
}
public bool Tr_Shot(int ent, int mask, ArrayList broken) { return ent == 0 || (ent > MaxClients && broken.FindValue(ent) < 0); }
void Panes()
{
	g_panes.Clear();
	static int id[PANES], hp[PANES]; static float mn[PANES][3], mx[PANES][3];
	ArrayList broken = new ArrayList();
	int n; float a[3], b[3], o[3], turn[3]; any way[7]; Frame f;
	for (int e = -1; n < PANES && (e = FindEntityByClassname(e, "func_breakable*")) != -1; n++) {
		id[n] = e; hp[n] = GetEntProp(e, Prop_Data, "m_iHealth");
		GetEntPropVector(e, Prop_Send, "m_vecOrigin", o); GetEntPropVector(e, Prop_Send, "m_vecMins", a); GetEntPropVector(e, Prop_Send, "m_vecMaxs", b);
		GetEntPropVector(e, Prop_Data, "m_angRotation", turn);
		// one that is turned: as far as it can reach; and room for a body
		float far = GetVectorLength(a) > GetVectorLength(b) ? GetVectorLength(a) : GetVectorLength(b); bool turned = GetVectorLength(turn) != 0.0;
		for (int k = 0; k < 3; k++) { mn[n][k] = o[k] + (turned ? -far : a[k]) - (k < 2 ? 18.0 : 72.0); mx[n][k] = o[k] + (turned ? far : b[k]) + (k < 2 ? 18.0 : 4.0); }
	}
	for (int i = 0; n > 0 && i < g_way.Length; i++) {
		g_way.GetArray(i, way); for (int k = 0; k < 3; k++) { a[k] = way[1 + k]; b[k] = way[4 + k]; }
		int what = way[0];
		if (what != WAY_SHOT) {
			for (int j = 0; j < n; j++) if (id[j] > 0 && Near(a, b, mn[j], mx[j]) && Touches(id[j], what, a, b, what == WAY_NADE ? 2.0 : 10.0)) { Gone(id[j], g_ts, broken); id[j] = 0; }
			continue;
		}
		// a bullet flies on through what it breaks
		for (int k = 0; k < 8; k++) {
			TR_TraceRayFilter(a, b, MASK_SHOT, RayType_EndPoint, Tr_Shot, broken);
			int j, hit = TR_DidHit() ? TR_GetEntityIndex() : 0; if (hit <= 0) break;
			while (j < n && id[j] != hit) j++;
			if (j == n || (hp[j] -= 25) > 0) break;
			TR_GetEndPosition(a); Gone(hit, g_ts, broken); id[j] = 0;
		}
	}
	for (int t = 0; n > 0 && t < g_nt; t++) for (int p = 0; p < g_np; p++) {
		g_frames.GetArray(t * g_np + p, f); if (!(f.flags & F_ALIVE)) continue;
		for (int j = 0; j < n; j++) if (id[j] > 0 && Near(f.pos, f.pos, mn[j], mx[j]) && Walks(id[j], p, t, 10.0)) {
			int first = t; while (first > 0 && t - first < 32 && Walks(id[j], p, first - 1, 18.0)) first--;
			Gone(id[j], first > 0 ? first : g_ts, broken); id[j] = 0;
		}
	}
	delete broken;
}
void Gone(int ent, int t, ArrayList broken)
{
	int v[2]; v[0] = EntIndexToEntRef(ent); v[1] = t; g_panes.PushArray(v); broken.Push(ent);
	float o[3]; GetEntPropVector(ent, Prop_Send, "m_vecOrigin", o);
	PrintToServer("[FR] pane at %.0f %.0f %.0f %s t=%d", o[0], o[1], o[2], t == g_ts ? "is broken from" : "breaks at", t);
}

// ------------------------------------------------------------------ play
public Action Cmd_Play(int args)
{
	if (g_state < ST_READY) { Err("not ready (%s), use fr_setup and wait for READY", g_stName[g_state]); return Plugin_Handled; }
	char b[16]; g_t0 = 0;
	if (args >= 1) { GetCmdArg(1, b, sizeof(b)); g_t0 = StringToInt(b); }
	if (g_t0 < 0 || g_t0 >= g_nt) { Err("start tick must be 0..%d", g_nt - 1); return Plugin_Handled; }
	StopPlay();
	g_ts = g_t0 - cv_preroll.IntValue;
	g_base = GetGameTickCount() + 2 - g_ts;
	if (cv_phase.FloatValue > 0.0) {           // start on the tick that puts a frame 1..2 ms before t=0 (each tick moves the 60 fps grid by 1.04 ms)
		int best; float want = 9.0;
		for (int j = 0; j < 16; j++) {
			float x = ((cv_phase.FloatValue - float(g_base + j + 1) * GetTickInterval()) * 60.0); x -= float(RoundToFloor(x));
			float d = FloatAbs(x - 0.91); if (d > 0.5) d = 1.0 - d;
			if (d < want) { want = d; best = j; }
		}
		g_base += best;
	}
	Event_t e;
	for (int i = 0; i < g_events.Length; i++) { g_events.GetArray(i, e); e.done = e.t < g_ts && e.type != EV_BOMB; g_events.SetArray(i, e); }
	Leftovers();
	Hand h; g_handPos = 0; g_seq = -1; g_unlook = 1 << 28;
	while (g_handPos < g_hand.Length) { g_hand.GetArray(g_handPos, h); if (h.t >= g_ts) break; g_handPos++; }
	Frame f; float ang[3];
	for (int p = 0; p < g_np; p++) {
		int c = Bot(p); if (!c) { Err("bot of player %d is missing, run fr_setup", p); return Plugin_Handled; }
		g_shotPos[p] = 0; g_relPos[p] = 0; g_expect[p] = 0; g_fired[p] = 0; g_retry[p] = 0; g_cmdTick[p] = -100000; g_switchWait[p] = 0; g_noGive[p] = -100000; g_handed[p] = 0; g_lift[p] = 0.0; g_zoom[p] = 0; g_planted[p] = false;
		Shot s;
		while (g_shotPos[p] < g_shots[p].Length) { g_shots[p].GetArray(g_shotPos[p], s); if (s.t >= g_ts) break; g_shotPos[p]++; }
		while (g_relPos[p] < g_reloads[p].Length && g_reloads[p].Get(g_relPos[p]) < g_ts) g_relPos[p]++;
		GetFrame(p, g_ts, f); g_cur[p] = f; g_prev[p] = f;
		if (!(f.flags & F_ALIVE)) { if (IsPlayerAlive(c)) ForcePlayerSuicide(c); continue; }
		if (GetClientTeam(c) != g_team[p]) CS_SwitchTeam(c, g_team[p]);
		CS_RespawnPlayer(c);
		ang[0] = f.pitch; ang[1] = f.yaw; ang[2] = 0.0;
		TeleportEntity(c, f.pos, ang, view_as<float>({ 0.0, 0.0, 0.0 }));
		SetEntProp(c, Prop_Send, "m_CollisionGroup", 2);
		SetEntProp(c, Prop_Send, "m_bGunGameImmunity", 0);
		SetEntityHealth(c, f.hp > 0 ? f.hp : 100);
		Equip(p, c);
	}
	Nade d;
	for (int i = 0; i < g_nades.Length; i++) { g_nades.GetArray(i, d); d.state = 0; d.ent = 0; d.fire = 0; if (d.tEnd <= g_ts || (d.tBoom <= g_ts && d.type != ND_SMOKE && d.type != ND_FIRE)) d.state = 3; g_nades.SetArray(i, d); }
	GameRules_SetProp("m_iRoundTime", 115);
	GameRules_SetPropFloat("m_fRoundStartTime", GetGameTime() + float(cv_preroll.IntValue + 2 - g_t0) * GetTickInterval() - cv_elapsed.FloatValue);
	HideBots();
	ServerCommand("r_cleardecals");
	if (cv_scoreT.IntValue >= 0) { CS_SetTeamScore(2, cv_scoreT.IntValue); SetTeamScore(2, cv_scoreT.IntValue); }
	if (cv_scoreCT.IntValue >= 0) { CS_SetTeamScore(3, cv_scoreCT.IntValue); SetTeamScore(3, cv_scoreCT.IntValue); }
	Panes();
	a_n = 0; a_err = 0.0; a_errMax = 0.0; g_late = 0; ResetStats();
	g_playing = true; g_ended = false; g_state = ST_PLAY; g_t = g_ts - 1;
	PrintToServer("[FR] play from t=%d (simulated from t=%d), server tick of t=0 is %d", g_t0, g_ts, g_base);
	return Plugin_Handled;
}
void StopPlay()
{
	g_playing = false;
	if (g_state == ST_PLAY) g_state = ST_READY;
}
public Action Cmd_Stop(int args) { StopPlay(); PrintToServer("[FR] stopped at t=%d", g_t); return Plugin_Handled; }
public Action Cmd_At(int args)
{
	At a; char s[320]; GetCmdArgString(s, sizeof(s)); TrimString(s);
	if (StrEqual(s, "clear")) { g_at.Clear(); return Plugin_Handled; }
	int i = FindCharInString(s, ' ');
	if (i < 0) { Err("usage: fr_at <replay tick> <console command>, or fr_at clear"); return Plugin_Handled; }
	strcopy(a.cmd, sizeof(a.cmd), s[i + 1]); s[i] = 0; a.t = StringToInt(s); TrimString(a.cmd);
	g_at.PushArray(a);
	return Plugin_Handled;
}
public Action Cmd_Status(int args)
{
	int h = Host();
	PrintToServer("[FR] state %s, t=%d of %d, players %d, bots %d, server tick %d, time %.4f, max clients %d", g_stName[g_state], g_t, g_nt, g_np, CountBots(0), GetGameTickCount(), GetGameTime(), MaxClients);
	if (h) PrintToServer("[FR] host team %d, observer mode %d target %d (pov client %d)", GetClientTeam(h), GetEntProp(h, Prop_Send, "m_iObserverMode"), GetEntPropEnt(h, Prop_Send, "m_hObserverTarget"), Bot(g_pov));
	for (int p = 0; p < g_np; p++) {
		int c = Bot(p); if (!c) { PrintToServer("[FR]  %d %s: no bot", p, g_name[p]); continue; }
		float o[3]; GetClientAbsOrigin(c, o); char w[32]; GetClientWeapon(c, w, sizeof(w));
		PrintToServer("[FR]  %d %s: client %d team %d alive %d hp %d %s at %.1f %.1f %.1f, shots %d of %d", p, g_name[p], c, GetClientTeam(c), IsPlayerAlive(c), GetClientHealth(c), w, o[0], o[1], o[2], g_fired[p], g_expect[p]);
	}
	return Plugin_Handled;
}
void ResetStats() { s_err = 0.0; s_errMax = 0.0; s_drift = 0.0; s_driftMax = 0.0; s_lift = 0.0; s_ang = 0.0; s_n = 0; s_errWho = -1; s_cmds = 0; }

public void OnGameFrame()
{
	if (g_state > ST_IDLE && g_state < ST_READY) { SetupTick(); return; }
	if (g_state >= ST_READY) Observe();
	if (!g_playing) return;
	int t = GetGameTickCount() - g_base;
	if (t < g_ts || t == g_t) return;
	if (t != g_t + 1) PrintToServer("[FR] tick jump %d -> %d", g_t, t);
	Measure(g_t);
	Hits(-1, g_t, true);          // what no attacker carried out in the last tick
	g_t = t;
	At a;
	for (int i = 0; i < g_at.Length; i++) {
		g_at.GetArray(i, a); if (a.t != t) continue;
		PrintToServer("[FR] at t=%d server tick %d time %.4f: %s", t, GetGameTickCount(), GetGameTime(), a.cmd);
		ServerCommand("%s", a.cmd);
	}
	for (int i = g_panes.Length - 1; i >= 0; i--) if (g_panes.Get(i, 1) <= t) {
		int e = EntRefToEntIndex(g_panes.Get(i)); if (e > 0) AcceptEntityInput(e, "Break");
		g_panes.Erase(i);
	}
	if (t == g_t0) PrintToServer("[FR] START t=%d server tick %d time %.4f", t, GetGameTickCount(), GetGameTime());
	if (t == g_nt && !g_ended) { g_ended = true; Summary(); }
	for (int p = 0; p < g_np; p++) {
		GetFrame(p, t - 1, g_prev[p]); GetFrame(p, t, g_cur[p]);
		int c = Bot(p); if (!c || !IsPlayerAlive(c)) continue;
		if (g_cur[p].flags & F_ALIVE) SetEntityHealth(c, g_cur[p].hp > 0 ? g_cur[p].hp : 1);
		else if (!KillPending(p, t)) { Dbg("player %d is dead in the demo without a kill event", p); ForcePlayerSuicide(c); }
	}
	Hits(-1, t, false);
	if (Bot(g_pov)) Money(Bot(g_pov));
	Bombs(t);
	Nades(t);
	if (cv_stats.BoolValue && t % 64 == 0 && t > g_ts) StatLine(t);
}
bool KillPending(int p, int t)
{
	Event_t e;
	for (int i = 0; i < g_events.Length; i++) { g_events.GetArray(i, e); if (e.type == EV_KILL && e.b == p && !e.done && e.t <= t + 8) return true; }
	return false;
}
void Observe()
{
	int h = Host(), v = Bot(g_pov);
	if (!h || g_hostPov) return;
	if (GetClientTeam(h) != CS_TEAM_SPECTATOR) { ChangeClientTeam(h, CS_TEAM_SPECTATOR); return; }
	if (g_look) return;
	if (!v || !IsPlayerAlive(v)) return;
	if (GetEntPropEnt(h, Prop_Send, "m_hObserverTarget") != v) SetEntPropEnt(h, Prop_Send, "m_hObserverTarget", v);
	if (GetEntProp(h, Prop_Send, "m_iObserverMode") != 4) SetEntProp(h, Prop_Send, "m_iObserverMode", 4);
}
void Measure(int t)
{
	if (t < g_ts) return;
	float o[3];
	for (int p = 0; p < g_np; p++) {
		int c = Bot(p); if (!c || !IsPlayerAlive(c) || !(g_cur[p].flags & F_ALIVE)) continue;
		GetClientAbsOrigin(c, o);
		float d = GetVectorDistance(o, g_cur[p].pos);
		s_err += d; s_n++; if (d > s_errMax) { s_errMax = d; s_errWho = p; }
		if (t >= g_t0) { a_err += d; a_n++; if (d > a_errMax) a_errMax = d; }
		if (FloatAbs(g_lift[p]) > FloatAbs(s_lift)) s_lift = g_lift[p];
		GetClientEyeAngles(c, o);
		float y = FloatAbs(o[1] - g_cur[p].yaw); while (y > 180.0) y = FloatAbs(y - 360.0);
		float x = FloatAbs(o[0] - g_cur[p].pitch); if (y > x) x = y; if (x > s_ang) s_ang = x;
	}
}
void StatLine(int t)
{
	int f, e, al;
	for (int p = 0; p < g_np; p++) { f += g_fired[p]; e += g_expect[p]; int c = Bot(p); if (c && IsPlayerAlive(c)) al++; }
	int n = s_n > 0 ? s_n : 1;
	PrintToServer("[FR] t=%d pos err mean %.2f max %.2f (p%d) | game drift mean %.2f max %.2f | lift %.1f | ang %.2f | shots %d/%d | alive %d | cmds %d", t, s_err / n, s_errMax, s_errWho, s_drift / n, s_driftMax, s_lift, s_ang, f, e, al, s_cmds);
	ResetStats();
}
void Summary()
{
	int bad; Event_t e;
	for (int i = 0; i < g_events.Length; i++) { g_events.GetArray(i, e); if (e.type == EV_KILL && !e.done) bad++; }
	PrintToServer("[FR] END server tick %d time %.4f | pos err mean %.3f max %.2f | shots late %d | kills not done %d", GetGameTickCount(), GetGameTime(), a_err / (a_n ? a_n : 1), a_errMax, g_late, bad);
	for (int p = 0; p < g_np; p++) if (g_fired[p] != g_expect[p]) Err("player %d fired %d of %d shots", p, g_fired[p], g_expect[p]);
}

// ------------------------------------------------------------------ the puppet
public Action OnPlayerRunCmd(int c, int &buttons, int &impulse, float vel[3], float angles[3], int &weapon, int &subtype, int &cmdnum, int &tickcount, int &seed, int mouse[2])
{
	int p = g_idx[c];
	if (p < 0 || g_state < ST_READY) return Plugin_Continue;
	Drive(c, p, buttons, impulse, vel, angles, weapon);
	g_oldBtn[p] = g_btn[p]; g_btn[p] = buttons;
	return Plugin_Changed;
}
// The command of a bot does not reach m_nButtons and the view angle in this build (fixangle stays set, buttons stay 0),
// so both are written right after the game took the command over, before movement and weapons look at them.
public void Hk_PreThink(int c)
{
	int p = g_idx[c];
	if (!g_playing || p < 0 || !IsPlayerAlive(c) || g_cmdTick[p] != g_t) return;
	int off = FindDataMapInfo(c, "v_angle"), b = g_btn[p], o = g_oldBtn[p];
	if (p == g_pov && g_air && cv_aircam.BoolValue) {          // clients saw him on the ground (see fr_aircam), the movement must not
		SetEntityFlags(c, GetEntityFlags(c) & ~FL_ONGROUND); SetEntPropEnt(c, Prop_Send, "m_hGroundEntity", -1);
	}
	SetEntData(c, off + 16, 0);
	SetEntDataFloat(c, off, g_cur[p].pitch); SetEntDataFloat(c, off + 4, g_cur[p].yaw); SetEntDataFloat(c, off + 8, 0.0);
	SetEntProp(c, Prop_Data, "m_nButtons", b); SetEntProp(c, Prop_Data, "m_afButtonLast", o);
	SetEntProp(c, Prop_Data, "m_afButtonPressed", (b ^ o) & b); SetEntProp(c, Prop_Data, "m_afButtonReleased", (b ^ o) & ~b);
}
void Drive(int c, int p, int &buttons, int &impulse, float vel[3], float angles[3], int &weapon)
{
	buttons = 0; impulse = 0; weapon = 0; vel[0] = 0.0; vel[1] = 0.0; vel[2] = 0.0;
	if (!g_playing || g_t < g_ts || !IsPlayerAlive(c)) return;
	bool again = g_cmdTick[p] == g_t; g_cmdTick[p] = g_t; s_cmds++;
	Frame f, q; f = g_cur[p]; q = g_prev[p];
	angles[0] = f.pitch; angles[1] = f.yaw; angles[2] = 0.0;

	// a frozen player gets an empty command from CBasePlayer::PlayerRunCommand (bots are frozen after the round restart)
	int raw = GetEntProp(c, Prop_Data, "m_fFlags");
	if (raw & (1 << 6)) SetEntProp(c, Prop_Data, "m_fFlags", raw & ~(1 << 6));

	// the game moves the bot from the last frame towards this one with its own walking code (steps, jump, legs)
	TeleportEntity(c, NULL_VECTOR, NULL_VECTOR, q.vel);
	float sp = SquareRoot(f.vel[0] * f.vel[0] + f.vel[1] * f.vel[1]), sq = SquareRoot(q.vel[0] * q.vel[0] + q.vel[1] * q.vel[1]);
	if (sp > 5.0 && sp > sq * 0.93) {
		float fw[3], rt[3], a[3]; a[1] = f.yaw;
		GetAngleVectors(a, fw, rt, NULL_VECTOR);
		vel[0] = GetVectorDotProduct(f.vel, fw) / sp * 450.0; vel[1] = GetVectorDotProduct(f.vel, rt) / sp * 450.0;
		if (vel[0] > 170.0) buttons |= IN_FORWARD; else if (vel[0] < -170.0) buttons |= IN_BACK;
		if (vel[1] > 170.0) buttons |= IN_MOVERIGHT; else if (vel[1] < -170.0) buttons |= IN_MOVELEFT;
	}
	if (f.flags & F_WALK) buttons |= IN_SPEED;
	SetEntPropFloat(c, Prop_Send, "m_flDuckAmount", q.duck); SetEntPropFloat(c, Prop_Send, "m_flDuckSpeed", 8.0);
	if (f.duck > q.duck || f.duck > 0.99) buttons |= IN_DUCK;
	if ((q.flags & F_GROUND) && !(f.flags & F_GROUND) && f.vel[2] > 100.0) buttons |= IN_JUMP;
	SetEntPropFloat(c, Prop_Send, "m_flStamina", 0.0);

	float past = float(GetEntProp(c, Prop_Send, "m_nTickBase")) * GetTickInterval() - 0.1;
	Hand h; bool look, hands = p == g_pov && !again && g_handPos < g_hand.Length;
	if (hands) { g_hand.GetArray(g_handPos, h); if (h.t > g_t) hands = false; else g_handPos++; }
	if (hands && h.what != HAND_UNLOOK) g_pick[h.what == HAND_LOOK ? 1 : 0] = h.pick;
	if (hands && h.what == HAND_DRAW && h.hold) { SetEntPropEnt(c, Prop_Send, "m_hActiveWeapon", -1); Dbg("player %d draws his weapon again", p); }   // selected again below
	int act = GetEntPropEnt(c, Prop_Send, "m_hActiveWeapon");
	// the weapon of this frame
	if (f.wpn >= 0) {
		int e = FindWeapon(c, f.wpn);
		if (e < 0 && !(g_wSlot[f.wpn] == 3 && g_t < g_noGive[p])) { e = HandOver(p, c, f.wpn); Dbg("player %d picks up %s", p, g_wName[f.wpn]); }
		if (e > 0 && e != act) {
			weapon = e;
			if (++g_switchWait[p] == 1) Dbg("player %d switches to %s", p, g_wName[f.wpn]);
			if (g_switchWait[p] > 3) { SetEntPropEnt(c, Prop_Send, "m_hActiveWeapon", e); act = e; if (g_switchWait[p] == 4) PrintToServer("[FR] t=%d player %d: switch to %s had to be forced", g_t, p, g_wName[f.wpn]); }
		} else g_switchWait[p] = 0;
	}
	if (g_planted[p] && f.wpn >= 0 && g_wDef[f.wpn] != C4 && act > 0 && Def(act) != C4) {
		int b = FindWeapon(c, FindW("weapon_c4")); if (b > 0) Strip(c, b);
		g_planted[p] = false;
	}
	if (act <= 0) return;
	// The game types the code itself while the button is down. Its own bomb never comes: the demo says when it lies there
	if ((f.flags & F_PLANT) && Def(act) == C4 && g_t >= g_plantAt[p]) {
		float now = past + 0.1; if (now < GetGameTime()) now = GetGameTime();
		if (!GetEntProp(act, Prop_Send, "m_bStartedArming")) { OpenTimers(c, act, past); Dbg("player %d plants", p); }
		else if (GetEntPropFloat(act, Prop_Send, "m_fArmedTime") < now + 0.2) SetEntPropFloat(act, Prop_Send, "m_fArmedTime", now + 0.2);
		buttons |= IN_ATTACK;
	}
	if (again) return;

	// a look at the weapon: the game plays it itself, a hold keeps it going
	if (hands && h.what == HAND_LOOK) { look = true; g_unlook = h.hold ? 1 << 28 : g_t + 2; }
	if (hands && h.what == HAND_UNLOOK) g_unlook = g_t;
	if (look) { FakeClientCommand(c, "+lookatweapon"); Dbg("player %d looks at his weapon", p); }
	else if (p == g_pov && g_t >= g_unlook) { FakeClientCommand(c, "-lookatweapon"); g_unlook = 1 << 28; }

	// shots: the button goes down only on the ticks of the demo, and all timers of the game are opened for that tick
	Shot s; bool fire;
	if (g_shotPos[p] < g_shots[p].Length) {
		g_shots[p].GetArray(g_shotPos[p], s);
		if (s.w >= 0 && g_wSlot[s.w] == 3) {                 // grenade: pull the pin, let go on the tick of the throw
			if (Def(act) == g_wDef[s.w] && g_t >= s.t - 45 && g_t < s.t) {
				buttons |= IN_ATTACK;
				if (g_t >= s.t - 16 && !GetEntProp(act, Prop_Send, "m_bPinPulled")) OpenTimers(c, act, past);
			}
			if (g_t >= s.t) { g_shotPos[p]++; g_noGive[p] = g_t + 64; }
		} else if (g_t >= s.t) {
			g_shotPos[p]++; fire = true;
			if (s.w >= 0 && g_wSlot[s.w] < 2) g_expect[p]++;
			if (s.w >= 0 && g_wSlot[s.w] != 2 && Def(act) != g_wDef[s.w]) PrintToServer("[FR] t=%d player %d fires %s but holds item %d", g_t, p, g_wName[s.w], Def(act));
		}
	}
	if (!fire && g_fired[p] < g_expect[p] - g_retry[p]) { fire = true; g_retry[p]++; g_late++; PrintToServer("[FR] t=%d player %d: a shot did not come out, once more", g_t, p); }
	if (fire) {
		buttons |= IN_ATTACK; OpenTimers(c, act, past);
		if (GetEntProp(act, Prop_Send, "m_iClip1") == 0) SetEntProp(act, Prop_Send, "m_iClip1", 1);
		if (f.wpn >= 0 && !g_wAuto[f.wpn]) SetEntProp(c, Prop_Send, "m_iShotsFired", 0);
		if (Def(act) == 64) SetEntPropFloat(act, Prop_Send, "m_flPostponeFireReadyTime", past);
	}
	// reload: by the event, or by the flag when the range starts inside a reload
	bool rel = g_relPos[p] < g_reloads[p].Length && g_reloads[p].Get(g_relPos[p]) <= g_t;
	if (rel) g_relPos[p]++;
	if (!rel && g_t == g_ts + 64 && g_ts >= 0 && (f.flags & F_RELOAD)) rel = true;
	if (rel && f.wpn >= 0 && g_wClip[f.wpn] > 0 && !GetEntProp(act, Prop_Data, "m_bInReload")) {
		OpenTimers(c, act, past); buttons |= IN_RELOAD;
		if (GetEntProp(act, Prop_Send, "m_iClip1") >= g_wClip[f.wpn]) SetEntProp(act, Prop_Send, "m_iClip1", g_wClip[f.wpn] - 1);
		if (GetEntProp(act, Prop_Send, "m_iPrimaryReserveAmmoCount") < g_wClip[f.wpn]) SetEntProp(act, Prop_Send, "m_iPrimaryReserveAmmoCount", g_wClip[f.wpn]);
		Dbg("player %d reloads", p);
	}
}
void OpenTimers(int c, int w, float past)
{
	SetEntPropFloat(c, Prop_Send, "m_flNextAttack", past);
	SetEntPropFloat(w, Prop_Send, "m_flNextPrimaryAttack", past);
	SetEntProp(w, Prop_Data, "m_bInReload", 0);
}
// a new animation of the hands: the one CS2 shows, if the weapon has several
void Variant(int vm, int w)
{
	if (w <= 0) return;
	int seq = GetEntProp(vm, Prop_Send, "m_nSequence"), def = Def(w);
	for (int i = 0; i < sizeof(g_vars); i++) {
		if (g_vars[i][0] != def) continue;
		int sum, now = -1, n = -1;
		for (int k = 0; k < 3; k++) { if (g_vars[i][2 + 2 * k] && g_vars[i][3 + 2 * k] == seq) now = k; sum += g_vars[i][2 + 2 * k]; }
		if (now < 0) continue;
		for (int r = g_pick[g_vars[i][1]] % sum; r >= 0; r -= g_vars[i][2 + 2 * n]) n++;
		if (n == now) return;
		SetEntProp(vm, Prop_Send, "m_nSequence", g_vars[i][3 + 2 * n]);
		// the idle animation waits for the end of this one
		SetEntPropFloat(w, Prop_Send, "m_flTimeWeaponIdle", GetEntPropFloat(w, Prop_Send, "m_flTimeWeaponIdle") + g_varLen[i][n] - g_varLen[i][now]);
		return;
	}
}
// after the movement, before the weapon and the animation: the exact state of the demo
public void Hk_PostThink(int c)
{
	int p = g_idx[c];
	if (!g_playing || p < 0 || !IsPlayerAlive(c) || g_cmdTick[p] != g_t) return;
	Frame f; f = g_cur[p]; float o[3], w[3];
	if (!(f.flags & F_ALIVE)) return;
	int vm = p == g_pov ? GetEntPropEnt(c, Prop_Send, "m_hViewModel") : 0;
	if (vm > 0 && GetEntProp(vm, Prop_Send, "m_nNewSequenceParity") != g_seq) {
		g_seq = GetEntProp(vm, Prop_Send, "m_nNewSequenceParity");
		Variant(vm, GetEntPropEnt(c, Prop_Send, "m_hActiveWeapon"));
		if (cv_debug.BoolValue) PrintToServer("[FR] t=%d hands: sequence %d, item %d, look %d", g_t, GetEntProp(vm, Prop_Send, "m_nSequence"), Def(GetEntPropEnt(c, Prop_Send, "m_hActiveWeapon")), GetEntProp(c, Prop_Send, "m_bIsLookingAtWeapon"));
	}
	GetClientAbsOrigin(c, o);
	FloorFix(p, f, w);
	float d = GetVectorDistance(o, w); s_drift += d; if (d > s_driftMax) s_driftMax = d;
	if (cv_debug.IntValue > 1 && p == g_pov) {
		float ea[3]; GetClientEyeAngles(c, ea); int aw = GetEntPropEnt(c, Prop_Send, "m_hActiveWeapon");
		PrintToServer("[FR] t=%d ang %.2f %.2f want %.2f %.2f buttons %x next %.3f %.3f tickbase %.3f time %.3f clip %d freeze %d", g_t, ea[0], ea[1], f.pitch, f.yaw, GetClientButtons(c), aw > 0 ? GetEntPropFloat(aw, Prop_Send, "m_flNextPrimaryAttack") : 0.0, GetEntPropFloat(c, Prop_Send, "m_flNextAttack"), GetEntProp(c, Prop_Send, "m_nTickBase") * GetTickInterval(), GetGameTime(), aw > 0 ? GetEntProp(aw, Prop_Send, "m_iClip1") : 0, GameRules_GetProp("m_bFreezePeriod"));
		PrintToServer("[FR] t=%d duck want %.3f game %.3f view %.2f drift %.2f", g_t, f.duck, GetEntPropFloat(c, Prop_Send, "m_flDuckAmount"), GetEntPropFloat(c, Prop_Send, "m_vecViewOffset[2]"), d);
	}
	int m = cv_posmode.IntValue;
	// over a wall in one step, without the frames in between that the client would draw inside of it
	if (p == g_pov && g_jumps.FindValue(g_t) >= 0) TeleportEntity(c, w, NULL_VECTOR, NULL_VECTOR);
	else if (m > 0 && d > 100.0) TeleportEntity(c, w, NULL_VECTOR, NULL_VECTOR);
	else if (m == 1 && d > cv_thresh.FloatValue) TeleportEntity(c, w, NULL_VECTOR, NULL_VECTOR);
	else if (m == 2) SilentOrigin(c, w);
	TeleportEntity(c, NULL_VECTOR, NULL_VECTOR, f.vel);
	if (g_hostPov && p == g_pov) { float va[3]; va[0] = f.pitch; va[1] = f.yaw; TeleportEntity(c, NULL_VECTOR, va, NULL_VECTOR); }
	// the camera follows the head of a ducked model, which is ahead of its position: the watched player only gets the eye height
	SetEntPropFloat(c, Prop_Send, "m_flDuckAmount", p == g_pov && !g_hostPov ? 0.0 : f.duck);
	float eye = 64.0 - 18.0 * f.duck * f.duck * (3.0 - 2.0 * f.duck);
	if (p == g_pov) {
		int k = g_t - cv_lag.IntValue; if (k < 0) k = 0;
		if (k < g_eye.Length) eye = f.pos[2] + view_as<float>(g_eye.Get(k)) - w[2];     // the lift of the feet does not move the camera
		int h = Host();                       // the camera of a spectator stands on his own view offset
		if (h) SetEntPropFloat(h, Prop_Send, "m_vecViewOffset[2]", eye);
	}
	SetEntPropFloat(c, Prop_Send, "m_vecViewOffset[2]", eye);
	int fl = GetEntityFlags(c);
	g_air = p == g_pov ? !(f.flags & F_GROUND) : g_air;
	if (f.flags & F_GROUND || (p == g_pov && cv_aircam.BoolValue)) { if (!(fl & FL_ONGROUND)) { SetEntityFlags(c, fl | FL_ONGROUND); SetEntPropEnt(c, Prop_Send, "m_hGroundEntity", 0); } }
	else {
		if (fl & FL_ONGROUND) { SetEntityFlags(c, fl & ~FL_ONGROUND); SetEntPropEnt(c, Prop_Send, "m_hGroundEntity", -1); }
	}
}
public void Hk_PostThinkPost(int c)
{
	int p = g_idx[c];
	if (!g_playing || p < 0 || g_cmdTick[p] != g_t) return;
	if (IsPlayerAlive(c)) {
		Zoom(c, p);
		SetEntProp(c, Prop_Send, "m_ArmorValue", g_arm[p]);
	}
	Hits(p, g_t, false);
	if (p == g_pov) Money(c);                  // after the kills: the reward of the game must not reach the HUD
}
// field of view of the POV in the demo, -1 = not known. Lifting the scope comes one tick later: with the frame
// grid of fr_phase every change is then seen on the same frame as in CS2, and the end of the zoom together with the shot
int PovFov(int t)
{
	if (t < 0) t = 0;
	if (g_fov.Length == 0) return -1;
	int n = g_fov.Length - 1, a = g_fov.Get(t > n ? n : t), b = g_fov.Get(t < 1 ? 0 : (t - 1 > n ? n : t - 1));
	return a > 0 && b == 0 ? 0 : a;
}
// The scope follows the demo, not the button: a shot, a reload or a switch cannot get it out of step.
void Money(int c) { if (cv_money.IntValue >= 0) SetEntProp(c, Prop_Send, "m_iAccount", cv_money.IntValue > 16000 ? 16000 : cv_money.IntValue); }
void Zoom(int c, int p)
{
	int w = GetEntPropEnt(c, Prop_Send, "m_hActiveWeapon"); if (w <= 0) return;
	int fov[2]; float rate = 0.05; char snd[48];
	switch (Def(w)) {
		case 9: { fov = { 40, 10 }; snd = "Weapon_AWP.Zoom"; }
		case 40: { fov = { 40, 15 }; snd = "Weapon_SSG08.Zoom"; }
		case 11: { fov = { 40, 15 }; snd = "Weapon_G3SG1.Zoom"; }
		case 38: { fov = { 40, 15 }; snd = "Weapon_SCAR20.Zoom"; }
		case 8, 39: { fov = { 45, 45 }; rate = 0.06; }
		default: { if (g_zoom[p]) { g_zoom[p] = 0; SetEntProp(c, Prop_Send, "m_bIsScoped", 0); SetEntProp(c, Prop_Send, "m_iFOV", 0); } return; }
	}
	int z = (g_cur[p].flags & F_SCOPED) ? 1 : 0;
	if (p == g_pov) {                          // the demo knows his field of view on every tick; CS2 shows it on that tick without a ramp
		int v = PovFov(g_t);
		if (v >= 0) z = v == 0 || v >= 90 ? 0 : (v * v < fov[0] * fov[1] ? 2 : 1);
	}
	if (g_t > g_nt + 8) z = 0;                 // the money that is recorded behind the end must not have a scope around it
	if (z != g_zoom[p]) {
		bool now = p == g_pov && PovFov(g_t) >= 0;
		SetEntProp(c, Prop_Send, "m_iFOVStart", now ? (z ? fov[z - 1] : 90) : (g_zoom[p] ? fov[g_zoom[p] - 1] : 90));
		SetEntPropFloat(c, Prop_Send, "m_flFOVTime", GetGameTime()); SetEntPropFloat(c, Prop_Send, "m_flFOVRate", now ? 0.0 : rate);
		if (z && snd[0]) EmitGameSoundToAll(snd, c);
		Dbg("player %d zoom %d", p, z);
		g_zoom[p] = z;
	}
	SetEntProp(c, Prop_Send, "m_iFOV", z ? fov[z - 1] : 0);
	SetEntProp(c, Prop_Send, "m_bIsScoped", z ? 1 : 0); SetEntProp(c, Prop_Send, "m_bResumeZoom", 0);
	SetEntProp(w, Prop_Send, "m_zoomLevel", z);
}

// ------------------------------------------------------------------ hits and kills
// who >= 0: those of this attacker, right after his shot. who < 0: those whose attacker cannot act, or with late = true all that are left.
void Hits(int who, int t, bool late)
{
	Event_t e;
	for (int i = 0; i < g_events.Length; i++) {
		g_events.GetArray(i, e);
		if (e.t > t) break;
		if (e.done || e.type == EV_BOMB || (!late && e.t != t)) continue;
		if (who >= 0 ? e.a != who : (!late && Bot(e.a) && IsPlayerAlive(Bot(e.a)))) continue;
		e.done = true; g_events.SetArray(i, e);
		int v = Bot(e.b), a = Bot(e.a);
		if (!v || !IsPlayerAlive(v)) { if (e.type == EV_KILL) Err("t=%d: victim %d is already dead", e.t, e.b); continue; }
		float dir[3], ap[3], vp[3]; GetClientAbsOrigin(v, vp);
		int g = e.type == EV_KILL ? (e.hs ? 1 : 3) : e.grp;
		vp[2] += (1.0 - 0.25 * g_cur[e.b].duck) * (g == 1 ? 63.0 : g == 2 ? 50.0 : g == 3 ? 40.0 : g == 6 || g == 7 ? 18.0 : 48.0);
		if (a) { GetClientEyePosition(a, ap); MakeVectorFromPoints(ap, vp, dir); NormalizeVector(dir, dir); } else dir[2] = -1.0;
		if (HasEntProp(v, Prop_Data, "m_LastHitGroup")) SetEntProp(v, Prop_Data, "m_LastHitGroup", g);
		bool bullet = a && !StrEqual(e.w, "inferno") && StrContains(e.w, "molotov") < 0 && StrContains(e.w, "grenade") < 0;
		int aw = a ? GetEntPropEnt(a, Prop_Send, "m_hActiveWeapon") : -1;
		if (e.type == EV_HURT) {
			g_arm[e.b] = g_arm[e.b] > e.arm ? g_arm[e.b] - e.arm : 0;
			bool natural = g_traceTick[e.b] == GetGameTickCount();
			if (cv_hurt.IntValue >= 1 && bullet && !natural) Blood(v, vp, dir, e.dmg);
			if (cv_hurt.IntValue >= 2 && !HasKill(i, e)) {
				SetEntityHealth(v, 200);
				SDKHooks_TakeDamage(v, a, a, float(e.dmg > 150 ? 150 : e.dmg), bullet ? DMG_BULLET : DMG_BURN, aw, NULL_VECTOR, vp);
				if (IsPlayerAlive(v)) SetEntityHealth(v, g_cur[e.b].hp > 0 ? g_cur[e.b].hp : 1);
			}
			Dbg("hurt %d -> %d, %d hp, group %d, bullet really hit: %d", e.a, e.b, e.dmg, e.grp, natural);
		} else {
			float force[3]; force = dir; ScaleVector(force, cv_force.FloatValue);
			SetEntityHealth(v, 1); SetEntProp(v, Prop_Send, "m_ArmorValue", 0);
			g_killIdx = i;
			SDKHooks_TakeDamage(v, a, a, 500.0, bullet ? DMG_BULLET : DMG_BLAST, aw, force, vp);
			if (IsPlayerAlive(v)) { Err("t=%d: damage did not kill %d, slaying", t, e.b); ForcePlayerSuicide(v); }
			g_killIdx = -1;
			PrintToServer("[FR] t=%d KILL %s -> %s with %s%s", g_t, e.a >= 0 ? g_name[e.a] : "world", g_name[e.b], e.w, late ? " (one tick late)" : "");
		}
	}
}
bool HasKill(int i, Event_t h)
{
	Event_t e;
	for (int k = i + 1; k < g_events.Length; k++) { g_events.GetArray(k, e); if (e.t != h.t) break; if (e.type == EV_KILL && e.b == h.b) return true; }
	return false;
}
void Blood(int v, const float pos[3], const float dir[3], int dmg)
{
	static int id = -1;
	if (id < 0) {
		int tb = FindStringTable("EffectDispatch"); char n[64];
		for (int i = 0; i < GetStringTableNumStrings(tb); i++) { ReadStringTable(tb, i, n, sizeof(n)); if (StrEqual(n, "csblood")) id = i; }
		if (id < 0) { Err("effect csblood is not in the table"); id = 0; }
	}
	if (id == 0) return;
	float o[3]; for (int i = 0; i < 3; i++) o[i] = pos[i] - dir[i] * 8.0;
	TE_Start("EffectDispatch");
	TE_WriteFloatArray("m_vOrigin.x", o, 3); TE_WriteFloatArray("m_vStart.x", o, 3);
	TE_WriteVector("m_vNormal", dir); TE_WriteFloat("m_flMagnitude", float(dmg)); TE_WriteFloat("m_flScale", 1.0);
	TE_WriteNum("entindex", v); TE_WriteNum("m_iEffectName", id);
	TE_SendToAll();
}

// ------------------------------------------------------------------ bomb
void Bombs(int t)
{
	Event_t e;
	for (int i = 0; i < g_events.Length; i++) {
		g_events.GetArray(i, e);
		if (e.type != EV_BOMB || e.done || e.t > t) continue;
		e.done = true; g_events.SetArray(i, e);
		if (!cv_bomb.BoolValue) continue;
		int b = -1;
		if (StrEqual(e.w, "planted")) {
			b = CreateEntityByName("planted_c4");
			if (b > 0) {
				DispatchSpawn(b); ActivateEntity(b); TeleportEntity(b, e.pos, NULL_VECTOR, NULL_VECTOR);
				SetEntProp(b, Prop_Send, "m_bBombTicking", 1);
				SetEntPropFloat(b, Prop_Send, "m_flC4Blow", GetGameTime() + 40.0 - float(t - e.t) * GetTickInterval());
				GameRules_SetProp("m_bBombPlanted", 1);
			}
			if (e.a >= 0 && e.a < g_np) g_planted[e.a] = true;
		} else {
			while ((b = FindEntityByClassname(b, "planted_c4")) != -1) RemoveEntity(b);
			GameRules_SetProp("m_bBombPlanted", 0);
		}
		Dbg("bomb %s", e.w);
	}
}

// ------------------------------------------------------------------ grenades
public void OnEntityCreated(int ent, const char[] cls)
{
	if (ent <= 0 || g_state < ST_READY) return;
	if (StrContains(cls, "_projectile") > 0) {
		if (g_making) g_made = ent;
		else SDKHook(ent, SDKHook_SpawnPost, Hk_KillSpawned);   // thrown by the hand of a bot: only the animation is wanted
	} else if (StrEqual(cls, "inferno") && g_playing) {
		Nade n; int best = -1;
		for (int i = 0; i < g_nades.Length; i++) { g_nades.GetArray(i, n); if (n.type == ND_FIRE && n.state == 2 && n.fire == 0) best = i; }
		if (best >= 0) { g_nades.GetArray(best, n); n.fire = EntIndexToEntRef(ent); g_nades.SetArray(best, n); Dbg("fire of grenade %d burns", n.id); }
	}
}
public void Hk_KillSpawned(int ent) { RemoveEntity(ent); }

void PathAt(Nade n, int t, float o[3])
{
	any a[4], b[4]; int m = n.path.Length;
	if (m == 0 || (t >= n.tBoom && n.type != ND_DECOY)) { o = n.boom; return; }
	n.path.GetArray(0, a);
	if (t > view_as<int>(a[0])) for (int i = 1; i <= m; i++) {
		if (i == m) {   // after the last sample: to the place of the explosion, if it is still ahead
			if (n.type == ND_DECOY || n.tBoom >= (1 << 28)) break;
			b[0] = n.tBoom; for (int j = 0; j < 3; j++) b[1 + j] = n.boom[j];
		} else n.path.GetArray(i, b);
		if (t <= view_as<int>(b[0])) {
			int len = view_as<int>(b[0]) - view_as<int>(a[0]); float k = len > 0 ? float(t - view_as<int>(a[0])) / float(len) : 1.0;
			for (int j = 0; j < 3; j++) o[j] = view_as<float>(a[1 + j]) + (view_as<float>(b[1 + j]) - view_as<float>(a[1 + j])) * k;
			return;
		}
		a = b;
	}
	for (int j = 0; j < 3; j++) o[j] = view_as<float>(a[1 + j]);
}
int MakeNade(Nade n, const float pos[3], const float vel[3])
{
	char cls[][] = { "weapon_smokegrenade", "weapon_molotov", "weapon_flashbang", "weapon_hegrenade", "weapon_decoy" };
	int o = Bot(n.thrower);
	for (int p = 0; !o && p < g_np; p++) o = Bot(p);
	bool inc = n.type == ND_FIRE && n.thrower >= 0 && g_team[n.thrower] == 3;
	int w = CreateEntityByName(inc ? "weapon_incgrenade" : cls[n.type]);
	if (w < 0 || !o || g_emit == null) { Err("grenade %d cannot be made", n.id); return 0; }
	DispatchSpawn(w);
	float ang[3], av[3]; av[0] = 600.0; av[1] = GetRandomFloat(-1200.0, 1200.0);
	g_making = true; g_made = 0;
	SDKCall(g_emit, w, pos, ang, vel, av, o);
	g_making = false;
	RemoveEntity(w);
	if (g_made <= 0) { Err("grenade %d: the game made no projectile", n.id); return 0; }
	SetEntityMoveType(g_made, MOVETYPE_NOCLIP);
	return g_made;
}
void Nades(int t)
{
	Nade n; float o[3], c[3], v[3]; float dt = GetTickInterval();
	for (int i = 0; i < g_nades.Length; i++) {
		g_nades.GetArray(i, n);
		if (n.state == 0 && t >= n.t0) {
			PathAt(n, t, o); PathAt(n, t + 1, c);
			for (int j = 0; j < 3; j++) v[j] = (c[j] - o[j]) / dt;
			int e = MakeNade(n, o, v);
			n.state = e ? 1 : 3; n.ent = e ? EntIndexToEntRef(e) : 0;
			g_nades.SetArray(i, n);
			Dbg("grenade %d (%s) appears at %.0f %.0f %.0f", n.id, g_ndName[n.type], o[0], o[1], o[2]);
			if (t < n.tBoom) continue;
		}
		int e = n.ent ? EntRefToEntIndex(n.ent) : -1;
		if (n.state == 1 && e <= 0) { if (n.type != ND_DECOY || t < n.tBoom - 128) Err("t=%d grenade %d (%s) vanished before it went off", t, n.id, g_ndName[n.type]); n.state = 3; g_nades.SetArray(i, n); }
		if (n.state == 1) {
			PathAt(n, t, o);
			GetEntPropVector(e, Prop_Data, "m_vecAbsOrigin", c);
			for (int j = 0; j < 3; j++) v[j] = (o[j] - c[j]) / dt;
			bool boom = t >= n.tBoom;
			if (boom && n.type == ND_DECOY) { RemoveEntity(e); n.state = 3; g_nades.SetArray(i, n); continue; }
			if (boom) {
				c = n.boom; if (n.type == ND_FIRE) c[2] += 3.0;
				SilentOrigin(e, c);
				if (n.type == ND_FIRE) { PathAt(n, n.tBoom - 3, c); for (int j = 0; j < 3; j++) v[j] = (n.boom[j] - c[j]) / (3.0 * dt); }
				else v = view_as<float>({ 0.0, 0.0, 0.0 });
				if (n.type == ND_FIRE) { SetEntityMoveType(e, MOVETYPE_FLYGRAVITY); if (v[2] > -300.0) v[2] = -300.0; }  // a molotov breaks by touching the floor
				TeleportEntity(e, NULL_VECTOR, NULL_VECTOR, v);
				SetEntPropFloat(e, Prop_Data, "m_flDetonateTime", 0.0);
				SetEntProp(e, Prop_Data, "m_nNextThinkTick", GetGameTickCount());
				n.state = 2; g_nades.SetArray(i, n);
				Dbg("grenade %d (%s) goes off", n.id, g_ndName[n.type]);
				continue;
			}
			TeleportEntity(e, NULL_VECTOR, NULL_VECTOR, v);
			if (GetVectorLength(v) < 2.0) SetEntPropVector(e, Prop_Data, "m_vecAngVelocity", view_as<float>({ 0.0, 0.0, 0.0 }));
			if (n.type != ND_DECOY) {   // the game's own fuse must not come first
				SetEntPropFloat(e, Prop_Data, "m_flDetonateTime", GetGameTime() + 100.0);
				if (n.type == ND_SMOKE) SetEntProp(e, Prop_Data, "m_nNextThinkTick", GetGameTickCount() + 64);
			}
		} else if (n.state == 2) {
			if (n.type == ND_FIRE && !n.fire && e > 0 && t < n.tBoom + 64) {     // the fuse is looked at by a think that may be late
				SetEntPropFloat(e, Prop_Data, "m_flDetonateTime", GetGameTime() - 1.0); SetEntProp(e, Prop_Data, "m_nNextThinkTick", GetGameTickCount());
			}
			if (t == n.tBoom + 8 || (t == g_ts + 8 && n.tBoom < g_ts)) CheckBoom(n, e, t);
			if (t >= n.tEnd) {
				if (n.type == ND_FIRE && n.fire) { int k = EntRefToEntIndex(n.fire); if (k > 0) RemoveEntity(k); }
				if (n.type == ND_SMOKE && e > 0) RemoveEntity(e);
				n.state = 3; g_nades.SetArray(i, n);
			}
		}
	}
}
void CheckBoom(Nade n, int e, int t)
{
	if (n.type == ND_SMOKE) {
		if (e <= 0 || !GetEntProp(e, Prop_Send, "m_bDidSmokeEffect")) { Err("t=%d smoke %d did not open", t, n.id); return; }
		if (n.tBoom < g_ts) SetEntProp(e, Prop_Send, "m_nSmokeEffectTickBegin", GetEntProp(e, Prop_Send, "m_nSmokeEffectTickBegin") - (g_ts - n.tBoom));
	} else if (n.type == ND_FIRE) { if (!n.fire || EntRefToEntIndex(n.fire) <= 0) Err("t=%d molotov %d makes no fire", t, n.id); }
	else if (e > 0 && !(HasEntProp(e, Prop_Send, "m_nExplodeEffectTickBegin") && GetEntProp(e, Prop_Send, "m_nExplodeEffectTickBegin"))) Err("t=%d grenade %d (%s) did not explode", t, n.id, g_ndName[n.type]);
}
