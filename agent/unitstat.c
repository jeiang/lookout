/* One scrape, then exit. systemd starts it per connection (Accept=yes), so nothing is resident between scrapes.
 * Prints the node_* metrics under the names node_exporter gives them, and adds what node_exporter lacks: CPU, memory,
 * swap and disk writes of every unit, from its cgroup.
 * Arguments: the units to report state for. */
#include <dirent.h>
#include <fcntl.h>
#include <glob.h>
#include <limits.h>
#include <mntent.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/statvfs.h>
#include <sys/utsname.h>
#include <systemd/sd-bus.h>
#include <unistd.h>

#define CG "/sys/fs/cgroup/system.slice"

static char buf[1 << 16];

static char *slurp(const char *path)
{
	int fd = open(path, O_RDONLY | O_CLOEXEC);
	ssize_t n, got = 0;

	if (fd < 0)
		return NULL;
	while ((n = read(fd, buf + got, sizeof(buf) - 1 - got)) > 0)
		got += n;
	close(fd);
	buf[got] = 0;
	return buf;
}

/* The number after key at the start of a line, or 0. */
static unsigned long long field(const char *text, const char *key)
{
	size_t n = strlen(key);

	for (const char *p = text; p; p = strchr(p, '\n'), p = p ? p + 1 : p)
		if (!strncmp(p, key, n) && (p[n] == ' ' || p[n] == ':'))
			return strtoull(p + n + 1, NULL, 10);
	return 0;
}

/* A file that holds one number. */
static void number(const char *path, const char *metric, double divide)
{
	char *t = slurp(path);

	if (t && *t)
		printf("%s %.10g\n", metric, strtod(t, NULL) / divide);
}

/* The share of time in which something waited for the CPU, memory or the disk. */
static void pressure(void)
{
	static const char *kinds[] = {"cpu", "memory", "io"};

	for (int i = 0; i < 3; i++) {
		char p[64], *t, *q;

		snprintf(p, sizeof(p), "/proc/pressure/%s", kinds[i]);
		if (!(t = slurp(p)))
			continue;
		if ((q = strstr(t, "some")) && (q = strstr(q, "total=")))
			printf("node_pressure_%s_waiting_seconds_total %.6f\n", kinds[i], strtoull(q + 6, NULL, 10) / 1e6);
		if (i && (q = strstr(t, "full")) && (q = strstr(q, "total=")))
			printf("node_pressure_%s_stalled_seconds_total %.6f\n", kinds[i], strtoull(q + 6, NULL, 10) / 1e6);
	}
}

/* Which NixOS system runs, and whether its kernel is the one that booted. */
static void system_link(void)
{
	char now[PATH_MAX], booted[PATH_MAX];
	ssize_t n = readlink("/run/current-system", now, sizeof(now) - 1);

	if (n < 0)
		return;
	now[n] = 0;
	printf("nixos_system{path=\"%s\"} 1\n", now);
	if (realpath("/run/current-system/kernel", now) && realpath("/run/booted-system/kernel", booted))
		printf("nixos_reboot_needed %d\n", !!strcmp(now, booted));
}

/* Temperatures and power as the kernel's drivers name them, and the load of an AMD GPU. */
static void sensors(void)
{
	glob_t g;
	char p[600], name[64], *t;

	if (!glob("/sys/class/hwmon/hwmon*/temp*_input", 0, NULL, &g))
		for (size_t i = 0; i < g.gl_pathc; i++) {
			const char *in = g.gl_pathv[i];
			int dir = strrchr(in, '/') - in, stem = strlen(in) - 6;
			char at[256] = "";
			double c;
			ssize_t n;

			if (!(t = slurp(in)) || !*t)
				continue;
			c = strtod(t, NULL) / 1000;
			snprintf(p, sizeof(p), "%.*s/name", dir, in);
			t = slurp(p);
			snprintf(name, sizeof(name), "%.*s", t ? (int)strcspn(t, "\n") : 0, t ? t : "");
			/* hwmon numbers change between boots; the device behind them does not. */
			snprintf(p, sizeof(p), "%.*s/device", dir, in);
			if ((n = readlink(p, at, sizeof(at) - 1)) > 0)
				at[n] = 0;
			snprintf(p, sizeof(p), "%.*s_label", stem, in);
			t = slurp(p);
			printf("node_hwmon_temp_celsius{chip=\"%s\",device=\"%s\",sensor=\"%.*s\"} %g\n", name, strrchr(at, '/') ? strrchr(at, '/') + 1 : at, t ? (int)strcspn(t, "\n") : stem - dir - 1, t ? t : in + dir + 1, c);
		}
	globfree(&g);
	if (!glob("/sys/class/drm/card*/device/gpu_busy_percent", 0, NULL, &g))
		for (size_t i = 0; i < g.gl_pathc; i++) {
			int dir = strrchr(g.gl_pathv[i], '/') - g.gl_pathv[i];

			number(g.gl_pathv[i], "gpu_busy_percent", 1);
			snprintf(p, sizeof(p), "%.*s/mem_info_vram_used", dir, g.gl_pathv[i]);
			number(p, "gpu_vram_used_bytes", 1);
			snprintf(p, sizeof(p), "%.*s/mem_info_vram_total", dir, g.gl_pathv[i]);
			number(p, "gpu_vram_total_bytes", 1);
			snprintf(p, sizeof(p), "%.*s/hwmon/hwmon*/power1_average", dir, g.gl_pathv[i]);
			glob_t w;
			if (!glob(p, 0, NULL, &w))
				number(w.gl_pathv[0], "gpu_power_watts", 1e6);
			globfree(&w);
		}
	globfree(&g);
}

static void host(void)
{
	static const char *modes[] = {"user", "nice", "system", "idle", "iowait", "irq", "softirq", "steal"};
	struct utsname u;
	char *t, *save;
	double l1, l5, l15;

	uname(&u);
	printf("node_uname_info{nodename=\"%s\",release=\"%s\",machine=\"%s\",sysname=\"%s\"} 1\n", u.nodename, u.release, u.machine, u.sysname);
	if ((t = slurp("/proc/loadavg")) && sscanf(t, "%lf %lf %lf", &l1, &l5, &l15) == 3)
		printf("node_load1 %g\nnode_load5 %g\nnode_load15 %g\n", l1, l5, l15);
	if ((t = slurp("/proc/meminfo"))) {
		static const char *keys[] = {"MemTotal", "MemFree", "MemAvailable", "AnonPages", "Cached", "Buffers", "Shmem", "SReclaimable", "SUnreclaim", "KernelStack", "PageTables", "Percpu", "SwapTotal", "SwapFree"};

		for (size_t i = 0; i < sizeof(keys) / sizeof(*keys); i++)
			printf("node_memory_%s_bytes %llu\n", keys[i], field(t, keys[i]) * 1024);
	}
	if ((t = slurp("/proc/stat"))) {
		printf("node_boot_time_seconds %llu\n", field(t, "btime"));
		for (char *l = strtok_r(t, "\n", &save); l; l = strtok_r(NULL, "\n", &save)) {
			unsigned long long v[8];
			int cpu;

			/* "cpu " without a number is the sum; sscanf would take its first value for a number. */
			if (l[3] != ' ' && sscanf(l, "cpu%d %llu %llu %llu %llu %llu %llu %llu %llu", &cpu, v, v + 1, v + 2, v + 3, v + 4, v + 5, v + 6, v + 7) == 9)
				for (int i = 0; i < 8; i++)
					printf("node_cpu_seconds_total{cpu=\"%d\",mode=\"%s\"} %.2f\n", cpu, modes[i], v[i] / 100.0);
		}
	}
	if ((t = slurp("/proc/net/dev")))
		for (char *l = strtok_r(t, "\n", &save); l; l = strtok_r(NULL, "\n", &save)) {
			unsigned long long rx, tx;
			char dev[32];

			if (sscanf(l, " %31[^:]: %llu %*u %*u %*u %*u %*u %*u %*u %llu", dev, &rx, &tx) == 3)
				printf("node_network_receive_bytes_total{device=\"%s\"} %llu\nnode_network_transmit_bytes_total{device=\"%s\"} %llu\n", dev, rx, dev, tx);
		}
	if ((t = slurp("/proc/diskstats")))
		for (char *l = strtok_r(t, "\n", &save); l; l = strtok_r(NULL, "\n", &save)) {
			unsigned long long rd, wr, reads, writes, busy;
			char dev[32];

			if (sscanf(l, "%*u %*u %31s %llu %*u %llu %*u %llu %*u %llu %*u %*u %llu", dev, &reads, &rd, &writes, &wr, &busy) == 6 && (rd || wr)) {
				printf("node_disk_read_bytes_total{device=\"%s\"} %llu\nnode_disk_written_bytes_total{device=\"%s\"} %llu\n", dev, rd * 512, dev, wr * 512);
				printf("node_disk_reads_completed_total{device=\"%s\"} %llu\nnode_disk_writes_completed_total{device=\"%s\"} %llu\n", dev, reads, dev, writes);
				printf("node_disk_io_time_seconds_total{device=\"%s\"} %.3f\n", dev, busy / 1e3);
			}
		}
	pressure();
	number("/proc/sys/net/netfilter/nf_conntrack_count", "node_nf_conntrack_entries", 1);
	if ((t = slurp("/proc/net/sockstat")) && (t = strstr(t, "TCP: inuse ")))
		printf("node_sockstat_TCP_inuse %llu\n", strtoull(t + 11, NULL, 10));
	system_link();
	sensors();

	FILE *m = setmntent("/proc/self/mounts", "r");
	struct mntent *e;
	struct statvfs s;

	while (m && (e = getmntent(m)))
		if (e->mnt_fsname[0] == '/' && !statvfs(e->mnt_dir, &s) && s.f_blocks) {
			const char *f = "node_filesystem_%s_bytes{device=\"%s\",fstype=\"%s\",mountpoint=\"%s\"} %llu\n";

			printf(f, "size", e->mnt_fsname, e->mnt_type, e->mnt_dir, (unsigned long long)s.f_blocks * s.f_frsize);
			printf(f, "avail", e->mnt_fsname, e->mnt_type, e->mnt_dir, (unsigned long long)s.f_bavail * s.f_frsize);
		}
}

static void cgroups(void)
{
	DIR *d = opendir(CG);
	struct dirent *e;
	char p[512], *t;

	while (d && (e = readdir(d))) {
		size_t n = strlen(e->d_name);
		unsigned long long w = 0;

		if (n < 9 || strcmp(e->d_name + n - 8, ".service"))
			continue;
#define READ(file) (snprintf(p, sizeof(p), CG "/%s/" file, e->d_name), t = slurp(p))
		if (READ("cpu.stat"))
			printf("unit_cpu_seconds_total{name=\"%s\"} %.3f\n", e->d_name, field(t, "usage_usec") / 1e6);
		if (READ("memory.stat"))
			printf("unit_memory_anon_bytes{name=\"%s\"} %llu\nunit_memory_file_bytes{name=\"%s\"} %llu\n", e->d_name, field(t, "anon"), e->d_name, field(t, "file"));
		if (READ("memory.swap.current"))
			printf("unit_memory_swap_bytes{name=\"%s\"} %llu\n", e->d_name, strtoull(t, NULL, 10));
		if (READ("io.stat")) {
			for (char *q = t; (q = strstr(q, "wbytes=")); q++)
				w += strtoull(q + 7, NULL, 10);
			printf("unit_disk_written_bytes_total{name=\"%s\"} %llu\n", e->d_name, w);
		}
	}
	if (d)
		closedir(d);
}

static void btrfs(void)
{
	glob_t g;
	char *t, *save;

	if (glob("/sys/fs/btrfs/*/devinfo/*/error_stats", 0, NULL, &g))
		return;
	for (size_t i = 0; i < g.gl_pathc; i++) {
		char fs[64], dev[16], kind[32];
		unsigned long long n;

		if (sscanf(g.gl_pathv[i], "/sys/fs/btrfs/%63[^/]/devinfo/%15[^/]", fs, dev) != 2 || !(t = slurp(g.gl_pathv[i])))
			continue;
		for (char *l = strtok_r(t, "\n", &save); l; l = strtok_r(NULL, "\n", &save))
			if (sscanf(l, "%31s %llu", kind, &n) == 2)
				printf("node_btrfs_device_errors_total{uuid=\"%s\",device=\"%s\",type=\"%s\"} %llu\n", fs, dev, kind, n);
	}
	globfree(&g);
}

#define SD "org.freedesktop.systemd1"

static sd_bus *bus;

/* What systemd says about a unit. A name it does not know, or a unit it cannot load, has that as its state. */
static void state(const char *unit)
{
	char *path, *load = NULL, *active = NULL;
	uint64_t t;
	uint32_t n;

	if (sd_bus_path_encode("/org/freedesktop/systemd1/unit", unit, &path) < 0)
		return;
#define NUMBER(kind, name, type, to) (sd_bus_get_property_trivial(bus, SD, path, SD "." kind, name, NULL, type, to) >= 0)
	sd_bus_get_property_string(bus, SD, path, SD ".Unit", "LoadState", NULL, &load);
	sd_bus_get_property_string(bus, SD, path, SD ".Unit", "ActiveState", NULL, &active);
	printf("node_systemd_unit_state{name=\"%s\",state=\"%s\"} 1\n", unit, !load || !active ? "unknown" : strcmp(load, "loaded") ? load : active);
	if (NUMBER("Unit", "InactiveExitTimestamp", 't', &t) && t)
		printf("unit_started_seconds{name=\"%s\"} %.0f\n", unit, t / 1e6);
	if (NUMBER("Timer", "LastTriggerUSec", 't', &t))
		printf("node_systemd_timer_last_trigger_seconds{name=\"%s\"} %.0f\n", unit, t / 1e6);
	if (NUMBER("Service", "NRestarts", 'u', &n))
		printf("node_systemd_service_restart_total{name=\"%s\"} %u\n", unit, n);
	free(path);
	free(load);
	free(active);
}

int main(int c, char **v)
{
	static char out[1 << 17];
	size_t got = 0;
	ssize_t n;

	/* Read the request first, or closing the socket resets the connection. */
	while ((n = read(0, buf + got, sizeof(buf) - 1 - got)) > 0) {
		got += n;
		buf[got] = 0;
		if (strstr(buf, "\r\n\r\n"))
			break;
	}
	setvbuf(stdout, out, _IOFBF, sizeof(out));
	fputs("HTTP/1.1 200 OK\r\nContent-Type: text/plain; version=0.0.4\r\nConnection: close\r\n\r\n", stdout);
	host();
	cgroups();
	btrfs();
	sd_bus_open_system(&bus);
	for (int i = 1; i < c; i++)
		state(v[i]);
	return 0;
}
