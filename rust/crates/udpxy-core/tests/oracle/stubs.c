/* Globals the C sources expect from extrn.c / udpxy.c (test-only). */
#include <stdio.h>
#include <signal.h>
#include "uopt.h"

const char  CMD_UDP[]         = "udp";
const char  CMD_STATUS[]      = "status";
const char  CMD_RESTART[]     = "restart";
const char  CMD_RTP[]         = "rtp";
const size_t CMD_UDP_LEN      = sizeof(CMD_UDP);
const size_t CMD_STATUS_LEN   = sizeof(CMD_STATUS);
const size_t CMD_RESTART_LEN  = sizeof(CMD_RESTART);
const size_t CMD_RTP_LEN      = sizeof(CMD_RTP);
const char COMPILE_MODE[] = "lean";
const char VERSION[] = "1.0";
const int BUILDNUM = 25;
const int PATCH = 2;
const char BUILD_TYPE[] = "prod";
FILE* g_flog = NULL;
volatile sig_atomic_t g_quit = 0;
struct udpxy_opt g_uopt;
