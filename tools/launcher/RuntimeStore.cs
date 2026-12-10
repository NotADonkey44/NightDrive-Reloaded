using System;
using System.IO;
using System.Linq;
using System.Text;
using System.Security.Cryptography;
using System.Collections.Generic;
internal static class RuntimeStore {
    // Only the play payload contributes to driver cache identity; offline tools and UI do not.
    static readonly string[] Manifest={
        "70CD803768353D29F9171501E0F50B45D91A9BA3787519F9EA04EE5EDA762C08 victory-dstorage-bridge.dll",
        "6C35EE8C7F5DCE60298AF921B6591BB93D46748EA83D2DA114181CCC5258A407 bindings.ini",
        "3972DC9744F6499F0F9B2DBF76696F2AE7AD8AF9B23DDE66D6AF86C9DFB36986 LICENSE-Victory.txt",
        Engine.Pin + " victory.exe"
    };
    internal static IEnumerable<string> PayloadFiles { get { return Manifest.Select(row=>row.Substring(65)); } }
    static string Id { get { using(var h=SHA256.Create()) return BitConverter.ToString(h.ComputeHash(Encoding.UTF8.GetBytes(string.Join("\n",Manifest)))).Replace("-",""); } }
    internal static bool Matches(string dir){return Directory.Exists(dir)&&Manifest.All(row=>{string f=Path.Combine(dir,row.Substring(65));return File.Exists(f)&&Engine.Hash(f)==row.Substring(0,64);});}
    internal static string Resolve(string home,string payload,string previous){
        string root=Directory.CreateDirectory(Path.Combine(home,"runtimes")).FullName, id=Id;
        string record=Path.Combine(root,id+".path"), installed=Path.Combine(root,id);
        using(var mutex=new System.Threading.Mutex(false,@"Local\VictoryRuntimeInstall"+id)){
            try{mutex.WaitOne();}catch(System.Threading.AbandonedMutexException){}
            try{
                if(File.Exists(record)) {string pinned=File.ReadAllText(record);if(Path.IsPathRooted(pinned)&&Matches(pinned))return pinned;}
                string selected=installed;
                if(Matches(installed)){} else if(previous!=null&&Matches(previous))selected=Path.GetFullPath(previous);
                else {
                    if(Directory.Exists(installed))throw new IOException("Installed runtime failed integrity check: "+installed);
                    string stage=Directory.CreateDirectory(installed+".tmp-"+Guid.NewGuid().ToString("N")).FullName;
                    try{foreach(string row in Manifest){string name=row.Substring(65),dst=Path.Combine(stage,name);Directory.CreateDirectory(Path.GetDirectoryName(dst));File.Copy(Path.Combine(payload,name),dst);}if(!Matches(stage))throw new IOException("Bundled runtime failed verification.");Directory.Move(stage,installed);}finally{if(Directory.Exists(stage))Directory.Delete(stage,true);}
                }
                string tmp=record+".new";File.WriteAllText(tmp,selected);if(File.Exists(record))File.Replace(tmp,record,null);else File.Move(tmp,record);
                return selected;
            }finally{mutex.ReleaseMutex();}
        }
    }
    internal static string Locate(){string home=Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),"Victory Launcher");return Resolve(home,Path.Combine(Engine.Root,"runtime"),null);}
}
