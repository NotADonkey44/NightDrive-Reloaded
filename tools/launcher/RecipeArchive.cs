using System;
using System.Collections.Generic;
using System.IO;
using System.IO.Compression;
using System.Linq;
using System.Security.Cryptography;
using System.Text;

internal static class RecipeArchive {
    const string Manifest = "victory-recipes-v1.sha256";
    static readonly string[] Files = { "known-shaders.bin", "early-pipelines.txt", "slow-pipelines.txt", "static-samplers.txt", "known-pipelines.bin" };
    static string Book { get { return Files[Files.Length-1]; } }
    internal static bool HasCatalog(string dir) {
        return new[]{Book,Files[0]}.All(n=>File.Exists(Path.Combine(dir,n)) && new FileInfo(Path.Combine(dir,n)).Length>0);
    }
    static string Hash(Stream s) { using(var sha=SHA256.Create()) return BitConverter.ToString(sha.ComputeHash(s)).Replace("-", ""); }
    static string Hash(string path) { using(var s=File.OpenRead(path)) return Hash(s); }
    static string Temporary(string dir) { return Path.Combine(dir,".recipes-"+Guid.NewGuid().ToString("N")); }

    internal static void Backup(string dir,string zipPath) { WriteZip(dir,zipPath,true); }
    static void WriteZip(string dir,string zipPath,bool requireCatalog) {
        if(requireCatalog && !HasCatalog(dir)) throw new IOException("No complete recipe catalog to back up. Play a scene or import recipes first.");
        string temp=Temporary(Path.GetDirectoryName(zipPath));
        try {
            using(var output=new FileStream(temp,FileMode.CreateNew))
            using(var zip=new ZipArchive(output,ZipArchiveMode.Create)) {
                var records=new List<string>();
                foreach(string n in Files) {
                    var path=Path.Combine(dir,n);
                    if(!File.Exists(path)) continue;
                    using(var source=File.OpenRead(path)) using(var entry=zip.CreateEntry(n).Open()) {
                        records.Add(n+" "+Hash(source));
                        source.Position=0;
                        source.CopyTo(entry);
                    }
                }
                using(var text=new StreamWriter(zip.CreateEntry(Manifest).Open(),new UTF8Encoding(false)))
                    foreach(var record in records) text.WriteLine(record);
            }
            if(File.Exists(zipPath)) File.Replace(temp,zipPath,null); else File.Move(temp,zipPath);
        } finally { if(File.Exists(temp)) File.Delete(temp); }
    }

    static void Extract(string zipPath,string stage) {
        using(var input=File.OpenRead(zipPath)) using(var zip=new ZipArchive(input,ZipArchiveMode.Read)) {
            var seen=new HashSet<string>(StringComparer.Ordinal);
            foreach(var entry in zip.Entries)
                if((entry.FullName!=Manifest && !Files.Contains(entry.FullName)) || !seen.Add(entry.FullName))
                    throw new InvalidDataException("This ZIP contains unexpected or duplicate recipe entries.");
            var manifest=zip.GetEntry(Manifest);
            // The manifest has exactly one short checksum line per supported entry.
            if(manifest==null || manifest.Length>Files.Sum(n=>n.Length+67)) throw new InvalidDataException("Not a supported Victory recipe backup.");
            string[] records;
            using(var s=manifest.Open()) {
                var data=new byte[(int)manifest.Length];
                int at=0;
                while(at<data.Length) { int n=s.Read(data,at,data.Length-at); if(n==0) throw new InvalidDataException("Truncated recipe manifest."); at+=n; }
                if(s.ReadByte()!=-1) throw new InvalidDataException("Invalid recipe manifest length.");
                records=Encoding.ASCII.GetString(data).Split(new[]{"\r\n","\n"},StringSplitOptions.RemoveEmptyEntries);
            }
            if(records.Length!=seen.Count-1) throw new InvalidDataException("Incomplete recipe manifest.");
            foreach(var record in records) {
                var parts=record.Split(' ');
                if(parts.Length!=2 || !Files.Contains(parts[0]) || !seen.Remove(parts[0]) || parts[1].Length!=64)
                    throw new InvalidDataException("Invalid recipe manifest entry.");
                var entry=zip.GetEntry(parts[0]);
                var path=Path.Combine(stage,parts[0]);
                using(var source=entry.Open()) using(var dest=new FileStream(path,FileMode.CreateNew)) {
                    byte[] buf=new byte[81920]; long remaining=entry.Length;
                    while(remaining>0) {
                        int n=source.Read(buf,0,(int)Math.Min(remaining,buf.Length));
                        if(n==0) throw new InvalidDataException("Truncated recipe entry: "+parts[0]);
                        dest.Write(buf,0,n); remaining-=n;
                    }
                    if(source.ReadByte()!=-1) throw new InvalidDataException("Invalid recipe entry length: "+parts[0]);
                }
                if(!String.Equals(Hash(path),parts[1],StringComparison.Ordinal)) throw new InvalidDataException("Checksum mismatch: "+parts[0]);
            }
        }
        if(!HasCatalog(stage)) throw new InvalidDataException("The ZIP does not contain both required recipe catalogs.");
    }

    // Caller holds the game lease. Stage and validate before touching the existing catalog.
    internal static string Restore(string dir,string zipPath) {
        Directory.CreateDirectory(dir);
        string stage=Directory.CreateDirectory(Temporary(dir)).FullName;
        var changed=new List<string>();
        try {
            Extract(zipPath,stage);
            string backup=null;
            if(Files.Any(n=>File.Exists(Path.Combine(dir,n)))) {
                var backups=Directory.CreateDirectory(Path.Combine(dir,"recipe-backups")).FullName;
                backup=Path.Combine(backups,"before-restore-"+DateTime.Now.ToString("yyyyMMdd-HHmmss-fff")+"-"+Guid.NewGuid().ToString("N")+".zip");
                WriteZip(dir,backup,false);
            }
            const string samplers="static-samplers.txt";
            var local=Path.Combine(dir,samplers); var imported=Path.Combine(stage,samplers);
            if(File.Exists(local)) {
                var old=File.ReadAllLines(local);
                var added=File.Exists(imported)?File.ReadAllLines(imported):new string[0];
                var seen=new HashSet<string>(old,StringComparer.Ordinal);
                File.WriteAllLines(imported,old.Concat(added.Where(line=>!String.IsNullOrWhiteSpace(line)&&seen.Add(line))));
            }
            try {
                foreach(var n in Files) {
                    var dest=Path.Combine(dir,n); var next=Path.Combine(stage,n); var prior=next+".previous";
                    if(File.Exists(next)) {
                        if(File.Exists(dest)) File.Replace(next,dest,prior); else File.Move(next,dest);
                    } else if(File.Exists(dest)) File.Move(dest,prior);
                    else continue;
                    changed.Add(n);
                }
            } catch {
                foreach(var n in Enumerable.Reverse(changed)) {
                    var dest=Path.Combine(dir,n); var prior=Path.Combine(stage,n+".previous");
                    if(File.Exists(prior)) {
                        if(File.Exists(dest)) File.Replace(prior,dest,null); else File.Move(prior,dest);
                    } else File.Delete(dest);
                }
                throw;
            }
            return backup;
        } finally { Directory.Delete(stage,true); }
    }

    internal static void Test(string root) {
        var src=Directory.CreateDirectory(Path.Combine(root,"source")).FullName;
        var dst=Directory.CreateDirectory(Path.Combine(root,"destination")).FullName;
        foreach(var n in Files) File.WriteAllText(Path.Combine(src,n),n);
        File.WriteAllLines(Path.Combine(src,"static-samplers.txt"),new[]{"b","c","a"});
        var zip=Path.Combine(root,"export.zip"); Backup(src,zip); Backup(src,zip);
        File.WriteAllText(Path.Combine(dst,Book),"original");
        File.WriteAllText(Path.Combine(dst,Files[0]),"original shaders");
        File.WriteAllLines(Path.Combine(dst,"static-samplers.txt"),new[]{"a","b"});
        foreach(var n in new[]{"host-pipelines.bin","warm-done.txt"}) File.WriteAllText(Path.Combine(dst,n),n);
        var backup=Restore(dst,zip);
        if(backup==null || !File.Exists(backup) || Hash(Path.Combine(src,Book))!=Hash(Path.Combine(dst,Book)) ||
            !File.ReadAllLines(Path.Combine(dst,"static-samplers.txt")).SequenceEqual(new[]{"a","b","c"})) throw new Exception("Recipe restore did not preserve catalog or sampler order");
        foreach(var n in new[]{"host-pipelines.bin","warm-done.txt"}) if(File.ReadAllText(Path.Combine(dst,n))!=n) throw new Exception("Restore touched compiled pipeline data");
        Restore(dst,backup);
        if(File.ReadAllText(Path.Combine(dst,Book))!="original") throw new Exception("Could not recover prior catalog");
        using(var stream=File.Open(zip,FileMode.Open)) using(var archive=new ZipArchive(stream,ZipArchiveMode.Update)) {
            using(var entry=archive.GetEntry(Book).Open()) entry.WriteByte(0);
        }
        try { Restore(dst,zip); throw new Exception("Invalid archive accepted"); } catch(InvalidDataException) {}
        if(File.ReadAllText(Path.Combine(dst,Book))!="original") throw new Exception("Invalid archive changed destination");
    }
}
